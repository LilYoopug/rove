//! A shared frame order for the root VM and Actor VMs.
#[path = "local_physics.rs"]
pub(crate) mod local_physics;
#[path = "character_touch.rs"]
pub(crate) mod character_touch;

/// The last frame's measured times (seconds), read by Stats.FrameTime, HeartbeatTime
/// and PhysicsStepTime and their *Ms twins. Roblox measures these every frame (a
/// server read 0.12 ms then 0.11 ms for HeartbeatTime); constants never happen there.
#[derive(Clone, Copy, Default)]
pub(super) struct FrameStats {
    world_uid: u64,
    pub(super) frame: f64,
    /// The whole engine step of the frame (scripts, physics, derived state).
    pub(super) step: f64,
    /// The Heartbeat job alone: dispatching PostSimulation and Heartbeat. A real
    /// client reports a fraction of a millisecond here (0.22 ms and 0.23 ms read
    /// on a real 0.751 client, 23 Dec 2026, with a 17 ms FrameTime and 1.2 ms
    /// PhysicsStepTime), not the whole frame's work.
    pub(super) heartbeat: f64,
    pub(super) physics: f64,
    pub(super) scripts: f64,
    pub(super) render: f64,
    /// Counts the frames of this VM, so per-frame figures can be told apart.
    pub(super) sequence: u64,
}

/// Record a finished frame of `seconds` without running one.
#[cfg(test)]
pub(super) fn finish_frame_for_test(lua: &Lua, ctx: &world::WorldRef, seconds: f64) {
    let sequence = lua.app_data_ref::<FrameStats>().map_or(0, |stats| stats.sequence) + 1;
    lua.set_app_data(FrameStats { world_uid: ctx.borrow().uid, frame: seconds, sequence, ..Default::default() });
}

pub(super) fn last_frame(lua: &Lua, ctx: &world::WorldRef) -> Option<FrameStats> {
    let stats = *lua.app_data_ref::<FrameStats>()?;
    (stats.world_uid == ctx.borrow().uid && stats.frame > 0.0
        && stats.frame.is_finite() && stats.frame.recip().is_finite()).then_some(stats)
}

pub(crate) fn install_world(ctx: &world::WorldRef) {
    local_physics::install_world(ctx);
    for key in ["SchedulerRate", "SchedulerDutyCycle"] {
        world::register_class_keyed_getter(ctx, "TaskScheduler", key, scheduler_stat);
    }
    for key in [
        "FrameTime",
        "HeartbeatTime",
        "HeartbeatTimeMs",
        "PhysicsStepTime",
        "PhysicsStepTimeMs",
    ] {
        world::register_keyed_getter(ctx, key, frame_stat);
    }
}

fn scheduler_stat(lua: &Lua, ctx: &world::WorldRef, _: &str, key: &str) -> mlua::Result<Option<Value>> {
    let value = match last_frame(lua, ctx) {
        None => 0.0,
        Some(stats) if key == "SchedulerRate" => stats.frame.recip(),
        Some(stats) => stats.step / stats.frame,
    };
    Ok(Some(Value::Number(value)))
}

fn frame_stat(
    lua: &Lua,
    ctx: &world::WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.class_name(id) != Some("Stats") {
        return Ok(None);
    }
    let Some(stats) = last_frame(lua, ctx) else {
        return Ok(None);
    };
    Ok(Some(Value::Number(match key {
        "FrameTime" => stats.frame,
        "HeartbeatTime" => stats.heartbeat,
        "HeartbeatTimeMs" => stats.heartbeat * 1000.0,
        "PhysicsStepTime" => stats.physics,
        "PhysicsStepTimeMs" => stats.physics * 1000.0,
        _ => return Ok(None),
    })))
}

use super::{movement, playback, scheduler, signals, world};
use mlua::{Lua, MultiValue, Thread, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

const DEFAULT_FPS_CAP: f64 = 60.0;
const MAX_FPS_CAP: f64 = 10_000.0;

#[derive(Clone)]
struct FpsCapRef(Rc<RefCell<FpsCapState>>);

struct FpsCapState {
    configured: f64,
    enforced_interval: Option<f64>,
    shared_bits: Arc<AtomicU64>,
}

impl Default for FpsCapState {
    fn default() -> Self {
        Self {
            configured: DEFAULT_FPS_CAP,
            enforced_interval: None,
            shared_bits: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let state = Rc::new(RefCell::new(FpsCapState::default()));
    lua.set_app_data(FpsCapRef(state.clone()));
    let globals = lua.globals();

    let set_state = state.clone();
    let set_fps = lua.create_function(move |_, value: Value| {
        let raw = match value {
            Value::Integer(n) => n as f64,
            Value::Number(n) => n,
            _ => {
                return Err(mlua::Error::RuntimeError(
                    "setfpscap expects a non-negative finite number".into(),
                ))
            }
        };
        if !raw.is_finite() || raw < 0.0 {
            return Err(mlua::Error::RuntimeError(
                "setfpscap expects a non-negative finite number".into(),
            ));
        }
        let mut guard = set_state.borrow_mut();
        if raw == 0.0 {
            guard.configured = 0.0;
            guard.enforced_interval = None;
            guard.shared_bits.store(0.0f64.to_bits(), Ordering::Release);
        } else {
            let clamped = raw.min(MAX_FPS_CAP);
            guard.configured = clamped;
            guard.enforced_interval = Some(1.0 / clamped);
            guard
                .shared_bits
                .store(clamped.to_bits(), Ordering::Release);
        }
        Ok(())
    })?;
    super::closures::mark_executor_closure(lua, &set_fps)?;
    globals.set("setfpscap", set_fps)?;

    let get_fps = lua.create_function(move |_, ()| Ok(state.borrow().configured))?;
    super::closures::mark_executor_closure(lua, &get_fps)?;
    globals.set("getfpscap", get_fps)?;
    local_physics::install(lua)?;
    Ok(())
}

pub(crate) fn fps_cap_handle(lua: &Lua) -> Option<Arc<AtomicU64>> {
    lua.app_data_ref::<FpsCapRef>()
        .map(|state| state.0.borrow().shared_bits.clone())
}

fn enforced_interval(lua: &Lua) -> Option<f64> {
    lua.app_data_ref::<FpsCapRef>()
        .and_then(|state| state.0.borrow().enforced_interval)
}

#[derive(Default)]
struct Timings(std::collections::BTreeMap<&'static str, crate::stage_timing::StageTiming>);
fn observe(lua: &Lua, name: &'static str, started: Instant) {
    if lua.app_data_ref::<Timings>().is_none() {
        lua.set_app_data(Timings::default());
    }
    lua.app_data_mut::<Timings>()
        .unwrap()
        .0
        .entry(name)
        .or_default()
        .observe(started);
}
/// `observe` for a stage whose time was measured inside another.
pub(in crate::rust_host) fn observe_spent(lua: &Lua, name: &'static str, spent: Duration) {
    if lua.app_data_ref::<Timings>().is_none() {
        lua.set_app_data(Timings::default());
    }
    lua.app_data_mut::<Timings>()
        .unwrap()
        .0
        .entry(name)
        .or_default()
        .observe_spent(spent);
}
pub(crate) fn timings(lua: &Lua) -> serde_json::Value {
    lua.app_data_ref::<Timings>()
        .map_or(serde_json::Value::Null, |v| serde_json::json!(v.0))
}

#[derive(Default)]
struct FrameAdmission {
    tick_fraction: f64,
    pending_ticks: [u8; 2],
    callbacks: Vec<(Thread, u64)>,
    elapsed: f64,
    /// Time owed to (positive) or borrowed from (negative) the FPS cap's interval by
    /// earlier frames. Polls arrive about one interval apart with timer jitter; requiring
    /// a full interval each time skipped every frame that came a little early (about half
    /// of them at 120 FPS), so frames may come up to `cap_tolerance` early and the
    /// difference is paid back, keeping the average at the cap.
    credit: f64,
    /// Receipts whose handlers this frame's unstarted callbacks were moved
    /// behind (bounded: see `receipt_before_unstarted_frame_callbacks`).
    receipts_ahead: u32,
    /// The figures of a frame whose callbacks VM preemption cut: published
    /// once they finish (see `publish_frame`).
    unpublished: Option<FrameStats>,
}

/// Make `stats` the last frame's figures. A real client runs a frame's
/// callbacks to the end before it finishes the frame, so a callback never
/// sees the figures of its own frame; here preemption can carry a callback
/// past the end of the frame step, and until it finishes the frame has not
/// ended: the figures wait for it (a script that read SceneTriangleCount
/// before and after a preempted stretch saw them change in one callback).
fn publish_frame(lua: &Lua, admission: &mut FrameAdmission) {
    if !admission.callbacks.is_empty() {
        return;
    }
    if let Some(stats) = admission.unpublished.take() {
        let sequence = lua.app_data_ref::<FrameStats>().map_or(0, |stats| stats.sequence) + 1;
        lua.set_app_data(FrameStats { sequence, ..stats });
    }
}

/// How early a capped frame may run: 15% of the interval, at most 2.5 ms.
fn cap_tolerance(interval: f64) -> f64 {
    (interval * 0.15).min(0.0025)
}

const PRE_PHYSICS_EVENTS: [&str; 5] = ["PreRender", "RenderStepped", "PreAnimation", "PreSimulation", "Stepped"];

/// The threads the last admitted frame started for its pre-physics phases
/// (held, so a finished one's address is not reused by a later callback).
#[derive(Default)]
struct PrePhysicsThreads(std::collections::HashMap<usize, Thread>);

/// Whether the running script is a callback of a phase a Roblox client runs
/// before its physics step. Its client steps a part such a callback moves
/// (a push out of what it overlaps, say) before the pose is sent; a part
/// moved in Heartbeat goes out where the script put it.
pub(crate) fn writing_before_physics(lua: &Lua) -> bool {
    lua.app_data_ref::<PrePhysicsThreads>()
        .is_some_and(|set| set.0.contains_key(&(lua.current_thread().to_pointer() as usize)))
}

/// A packet was received while the admitted frame's callbacks (Heartbeat,
/// RenderStepped, ...) are still queued from an earlier poll (the step ran out
/// of time before they started). A real client reads its network data before
/// the frame's Heartbeat and runs that data's handlers there, so a Heartbeat
/// callback never sees a received removal whose handlers have not run yet
/// (Jailbreak's Std.Interval, on Heartbeat, walks InventoryItem objects its
/// binder drops from CollectionService's removed signal: `item.Parent.Parent`
/// of an item in a leaving Player). The callbacks that have not started (a
/// handler, or a `Heartbeat:Wait()` the frame resumed) move behind what the
/// receipt put in the ready queue since `mark`; one whose run VM preemption
/// cut stays ahead, since nothing may run inside it.
#[cfg(test)]
pub(crate) fn receipt_before_unstarted_frame_callbacks(
    lua: &Lua,
    scheduler: &scheduler::SchedulerRef,
    mark: Option<u64>,
) -> usize {
    receipt_before_unstarted_work(lua, scheduler, mark, false).0
}

/// `receipt_before_unstarted_frame_callbacks`, and in an Immediate place
/// (`immediate`) the same for every other unstarted entry no receipt queued:
/// the main thread of a script woken from `task.wait`, a deferred thread. A
/// real client runs a received packet's Immediate handlers while it reads the
/// packet, so no script that resumes afterwards finds what the packet removed
/// still listed by a binder whose removed handler has not run (Jailbreak's
/// main LocalScript, in HoldEService.init and TeamChooseUI.Show, walking
/// InventoryItem objects: "InventoryItemUtils:109: attempt to index nil with
/// 'Parent'"). Returns how many frame callbacks and other entries moved.
pub(crate) fn receipt_before_unstarted_work(
    lua: &Lua,
    scheduler: &scheduler::SchedulerRef,
    mark: Option<u64>,
    immediate: bool,
) -> (usize, usize) {
    let Some(mark) = mark else { return (0, 0) };
    let mut admission = lua.app_data_mut::<FrameAdmission>();
    // A client that receives faster than its scripts drain must still reach
    // its Heartbeat: past this many receipts the frame keeps its place.
    let (callbacks, frame_moves): (&[(Thread, u64)], bool) = match admission.as_deref() {
        Some(admission) => (&admission.callbacks, !admission.callbacks.is_empty() && admission.receipts_ahead < MAX_RECEIPTS_AHEAD),
        None => (&[], false),
    };
    let moved = scheduler::requeue_behind_receipt(scheduler, callbacks, frame_moves, immediate, mark);
    if moved.0 != 0 {
        if let Some(admission) = admission.as_deref_mut() {
            admission.receipts_ahead += 1;
        }
    }
    moved
}

/// How many receipts one admitted frame's callbacks may wait behind.
const MAX_RECEIPTS_AHEAD: u32 = 16;

pub(crate) fn step(
    lua: &Lua,
    ctx: &world::WorldRef,
    scheduler: &scheduler::SchedulerRef,
    _started: Instant,
    elapsed: f64,
    budget: Duration,
) -> mlua::Result<scheduler::StepReport> {
    let mut admission = lua.remove_app_data::<FrameAdmission>().unwrap_or_default();
    let elapsed = if elapsed.is_finite() { elapsed.max(0.) } else { 0. };
    admission.elapsed += elapsed;
    admission.credit += elapsed;
    let unfinished = |admission: &mut FrameAdmission| admission.callbacks.retain(|(thread, yields)| {
        scheduler::frame_callback_unfinished(scheduler, thread, *yields)
    });
    unfinished(&mut admission);
    publish_frame(lua, &mut admission);
    if !admission.callbacks.is_empty()
        || enforced_interval(lua)
            .is_some_and(|min_dt| admission.credit < min_dt - cap_tolerance(min_dt))
    {
        // VM preemption is not a script yield. Finish the already admitted
        // frame (or wait for the configured FPS interval) before producing
        // another batch; ordinary jobs still advance.
        let report = scheduler::step(lua, scheduler, Instant::now(), budget);
        unfinished(&mut admission);
        publish_frame(lua, &mut admission);
        lua.set_app_data(admission);
        return Ok(report);
    }
    let elapsed = admission.elapsed;
    if !world::uses_actor_namespace(ctx) {
        let w = ctx.borrow();
        let clock = &w.frame_clock;
        clock.number.set(clock.number.get().saturating_add(1));
        clock.seconds.set(clock.seconds.get() + elapsed);
    }
    // Keep sub-tick time across admitted frames. Limit backlog after a
    // suspended client to one second of catch-up work.
    let ticks = admission.tick_fraction + elapsed.max(0.).min(1.) * 60.;
    let due = (ticks + 1e-9).floor() as u8;
    let tick_fraction = ticks - f64::from(due);
    super::visual_effects::tick(ctx, elapsed);
    super::styling::tick(ctx, elapsed);
    super::gui::momentum::tick(lua, ctx, elapsed)?;
    super::gui::kept_layout_frame(ctx);
    let credit = enforced_interval(lua).map_or(0.0, |min_dt| {
        (admission.credit - min_dt).clamp(-cap_tolerance(min_dt), min_dt)
    });
    let callbacks = RefCell::new(Vec::new());
    let stage = Instant::now();
    let frame_started = stage;
    super::bindables::prune_inactive_callers(lua);
    super::remotes::prune_inactive_callers(lua, ctx)?;
    world::resolve_instance_handle_waiters(lua, ctx)?;
    if !world::uses_actor_namespace(ctx) {
        super::camera::ensure_current_camera(lua, ctx)?;
    }
    let service = ctx.borrow().services.get("RunService").cloned();
    // The callbacks of the phases a Roblox client runs before its physics
    // step (PreRender/RenderStepped and BindToRenderStep, PreAnimation,
    // PreSimulation/Stepped): a part they move is stepped before it is sent.
    lua.set_app_data(PrePhysicsThreads::default());
    let note_pre_physics = |batch: &[(Thread, u64)]| {
        if let Some(mut set) = lua.app_data_mut::<PrePhysicsThreads>() {
            set.0.extend(batch.iter().map(|(thread, _)| (thread.to_pointer() as usize, thread.clone())));
        }
    };
    let fire = |events: &[&str]| -> mlua::Result<()> {
        if let Some(id) = &service {
            for event in events {
                // Check at delivery time: earlier phases can install later
                // listeners. No key means no receiver or waiter to queue.
                if !signals::has_signal_key(lua, ctx, id, event) {
                    continue;
                }
                let args = if *event == "Stepped" {
                    MultiValue::from_vec(vec![
                        Value::Number(ctx.borrow().frame_clock.seconds.get()),
                        Value::Number(elapsed),
                    ])
                } else {
                    MultiValue::from_vec(vec![Value::Number(elapsed)])
                };
                let batch = scheduler::frame_callback_batch(scheduler, || {
                    signals::fire(lua, ctx, id, event, args)
                })?;
                if PRE_PHYSICS_EVENTS.contains(event) {
                    note_pre_physics(&batch);
                }
                callbacks.borrow_mut().extend(batch);
            }
        }
        Ok(())
    };
    let prune_finished = || {
        if let Some(mut set) = lua.app_data_mut::<PrePhysicsThreads>() {
            callbacks.borrow_mut().retain(|(thread, yields)| {
                let keep = scheduler::frame_callback_unfinished(scheduler, thread, *yields);
                if !keep { set.0.remove(&(thread.to_pointer() as usize)); }
                keep
            });
        }
    };
    // Run one fixed tick at a time. A callback can replace a binding, and
    // a paused client must not allocate a full second of threads up front.
    let run_phase = |phase: &str, events: &[&str], allowance: Duration, pending: &mut u8|
        -> mlua::Result<scheduler::StepReport> {
        let mut ticks = pending.saturating_add(due).min(60);
        *pending = 0;
        let mut total = scheduler::StepReport::default();
        loop {
            let fixed = service.as_ref().filter(|id| ticks > 0 && signals::has_signal_key(lua, ctx, id, phase));
            let last = fixed.is_none() || ticks <= 1;
            let slice = allowance.saturating_sub(total.execution_time);
            let report = scheduler::step_phase(lua, scheduler, slice, || {
                if let Some(id) = fixed {
                    let batch = scheduler::frame_callback_batch(scheduler, || {
                        signals::fire_fixed(lua, ctx, id, phase)
                    })?;
                    note_pre_physics(&batch);
                    callbacks.borrow_mut().extend(batch);
                }
                if last { fire(events)?; }
                Ok(())
            })?;
            total.execution_time += report.execution_time;
            total.resumed += report.resumed;
            total.completed += report.completed;
            total.preempted += report.preempted;
            total.errors.extend(report.errors);
            if last { return Ok(total); }
            ticks -= 1;
            // Drop completed coroutine handles before allocating the next batch.
            prune_finished();
            if total.execution_time >= allowance || report.ready != 0 {
                // Preserve unstarted ticks across admission backpressure;
                // normal frame events are still emitted exactly once.
                *pending = ticks;
                ticks = 0;
            }
        }
    };
    // Reserve execution time for every phase. Unused time carries forward,
    // but a native callback that overruns its slice cannot starve later queues.
    // Keep accounting actual execution time in the returned report.
    observe(lua, "prepare", stage);
    let stage = Instant::now();
    // Frame signal batches (RenderStepped, Stepped, Heartbeat) are where game
    // scripts do their per-frame work; give each phase half the slice so a
    // large connection count finishes instead of aborting mid-callback.
    let reserved = budget / 2;
    let animation = run_phase("fixed:animation", &["PreAnimation"], reserved, &mut admission.pending_ticks[0])?;
    observe(lua, "pre_animation", stage);
    let stage = Instant::now();
    playback::step(lua, ctx, elapsed)?;
    observe(lua, "playback", stage);
    let stage = Instant::now();
    let remaining = budget.saturating_sub(animation.execution_time.min(reserved));
    let simulation_allowance = remaining.saturating_sub(reserved);
    let simulation = run_phase("fixed:simulation", &["PreSimulation", "Stepped"],
        simulation_allowance, &mut admission.pending_ticks[1])?;
    observe(lua, "pre_simulation", stage);
    // Animator targets and PreSimulation edits are a single batch. Physics
    // and the same frame's contact tests must see the resulting poses.
    let stage = Instant::now();
    movement::advance_motors(lua, ctx, elapsed, None, None)?;
    movement::flush_joint_poses(lua, ctx)?;
    observe(lua, "joints", stage);
    let physics_started = Instant::now();
    super::geometry::explosion::step(lua,ctx,elapsed)?;
    local_physics::step_auto(lua, ctx, elapsed)?;
    character_touch::step(lua, ctx)?;
    let physics_time = physics_started.elapsed().as_secs_f64();
    let stage = Instant::now();
    world::live_collections::refresh(lua, ctx)?;
    world::refresh_derived_properties(lua)?;
    super::pathfinding::refresh(lua, ctx, elapsed)?;
    observe(lua, "derived_properties", stage);
    // After the simulation a Roblox frame goes on in this order (its task
    // scheduler documentation, "Scheduler priority"): the PostSimulation
    // event; the threads that wait in the task library and are due ("resume
    // delayed threads"); the Heartbeat event; and, after input, the render
    // step. Each is a resumption point of its own ("Deferred engine events"):
    // what its scripts defer, deferred event handlers included, runs before
    // the next one begins. All four used to share one queue, in the order
    // Heartbeat, render step, waiting threads, with everything they deferred
    // at the very end: a listener queued by the camera's render-step update
    // ran after a resumed thread had destroyed what the listener draws, and
    // before the Destroying handler that disconnects it (Fluent's acrylic
    // blur: 'Mesh is not a valid member of Part "Body"').
    let tail = remaining.saturating_sub(simulation.execution_time.min(simulation_allowance));
    let mut spent = Duration::ZERO;
    // The Heartbeat job as Stats reports it: dispatching PostSimulation and
    // Heartbeat, not the scripts they run.
    let heartbeat = std::cell::Cell::new(0.0);
    let dispatch = |events: &[&str]| {
        let started = Instant::now();
        let fired = fire(events);
        heartbeat.set(heartbeat.get() + started.elapsed().as_secs_f64());
        fired
    };
    // First the work queued before this point, with what it defers: the
    // handlers of what was received before the frame (Deferred events, a
    // WaitForChild it answered), network answers, executor jobs, what the
    // physics step fired and what the earlier stages could not finish. A
    // Roblox client applies what it receives before the frame's first
    // resumption point (PreAnimation), so its handlers come before the
    // PostSimulation event; with one queue they also did here, as the event's
    // listeners were queued behind them. (Whether they run before or after
    // the PreAnimation and PreSimulation listeners, as here, was not checked
    // on a real client.)
    let stage = Instant::now();
    let queued = scheduler::step_queued(lua, scheduler, Instant::now(), tail);
    spent += queued.execution_time;
    observe(lua, "queued_work", stage);
    let stage = Instant::now();
    let post_simulation =
        scheduler::step_phase(lua, scheduler, tail.saturating_sub(spent), || dispatch(&["PostSimulation"]))?;
    spent += post_simulation.execution_time;
    observe(lua, "post_simulation", stage);
    let stage = Instant::now();
    // The task library's waiting threads that are due.
    let mut result = scheduler::step_delayed(lua, scheduler, Instant::now(), tail.saturating_sub(spent));
    spent += result.execution_time;
    observe(lua, "ordinary_tasks", stage);
    // The client's voice CoreScripts start once LocalPlayer exists (`voice_chat`).
    super::voice_chat::step(lua, ctx)?;
    super::voice_listen::step(lua, ctx)?;
    let stage = Instant::now();
    let heartbeat_step = scheduler::step_phase(lua, scheduler, tail.saturating_sub(spent), || dispatch(&["Heartbeat"]))?;
    spent += heartbeat_step.execution_time;
    // Headless render work is dispatch of the render signals and bindings;
    // the scripts they run are charged to the scheduler.
    let render = std::cell::Cell::new(0.0);
    // The engine lays its GUI out after the RenderStepped and PreRender
    // handlers. In an Immediate place they have run by then (a size they
    // write is laid out this frame) and what the layout fires runs inside
    // it; in a Deferred place what it fires queues behind them, and what
    // they write waits for the next frame's layout (see `layout_events`).
    let immediate_layout = super::immediate_signals::signal_behavior(ctx).immediate();
    let render_step = scheduler::step_phase(lua, scheduler, tail.saturating_sub(spent), || {
        let started = Instant::now();
        fire(&["PreRender", "RenderStepped"])?;
        let bound = scheduler::frame_callback_batch(scheduler, || super::render_steps::replay(lua, elapsed))?;
        note_pre_physics(&bound);
        render.set(started.elapsed().as_secs_f64());
        if immediate_layout && super::gui::layout_events::watching(lua, ctx) {
            // After the handlers this step resumes, before anything they
            // defer: a thread a RenderStepped handler defers writes after
            // the layout (real client, probe abs2 M01).
            let layout = scheduler::frame_callback_batch(scheduler, || super::gui::layout_events::queue_frame(lua, ctx))?;
            callbacks.borrow_mut().extend(layout);
        } else {
            let started = Instant::now();
            super::gui::layout_events::frame(lua, ctx)?;
            observe_spent(lua, "gui_layout", started.elapsed());
        }
        Ok(())
    })?;
    spent += render_step.execution_time;
    observe(lua, "post_signals", stage);
    let stage = Instant::now();
    // The threads that wait in the legacy wait(), spawn() and delay() have a
    // resumption point of their own, after the render step and before the
    // next frame's PreAnimation ("Deferred engine events"): they close the
    // frame, where they resumed when every sleeper woke at its end, behind
    // the work that was queued before the frame (what was received).
    let legacy = scheduler::step_legacy_waits(lua, scheduler, Instant::now(), tail.saturating_sub(spent));
    observe(lua, "legacy_waits", stage);
    let (heartbeat, render) = (heartbeat.get(), render.get());
    for phase in [animation, simulation, queued, post_simulation, heartbeat_step, render_step, legacy] {
        result.execution_time += phase.execution_time;
        result.resumed += phase.resumed;
        result.completed += phase.completed;
        result.preempted += phase.preempted;
        result.errors.extend(phase.errors);
    }
    // The queues as the whole frame leaves them, not as the middle step did.
    let queues = scheduler::snapshot(scheduler);
    result.ready = queues.ready;
    result.sleeping = queues.sleeping;
    result.waiting = queues.waiting;
    let stats = FrameStats {
        sequence: 0,
        world_uid: ctx.borrow().uid,
        frame: elapsed,
        step: frame_started.elapsed().as_secs_f64(),
        heartbeat,
        physics: physics_time,
        scripts: result.execution_time.as_secs_f64(),
        render,
    };
    prune_finished();
    let mut admission = FrameAdmission {
        tick_fraction,
        pending_ticks: admission.pending_ticks,
        callbacks: callbacks.into_inner(),
        elapsed: 0.0,
        credit,
        receipts_ahead: 0,
        unpublished: Some(stats),
    };
    publish_frame(lua, &mut admission);
    lua.set_app_data(admission);
    Ok(result)
}

#[cfg(test)]
#[path = "frame_publish_tests.rs"]
mod frame_publish_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc, time::Duration};
    #[test]
    fn game_time_agrees_with_stepped_and_late_actor_bindings() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run","Workspace":"ws"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            game:GetService("RunService").Stepped:Connect(function(t, dt)
                stamp, delta, observed = t, dt, time()
            end)
        "#).exec().unwrap();
        let start = Instant::now();
        let pump = |dt| {
            let report = step(&lua, &ctx, &scheduler, start, dt, Duration::from_millis(100)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
        };
        pump(0.25);
        lua.load("assert(stamp == .25 and observed == stamp and delta == .25, tostring(stamp))").exec().unwrap();
        let actor = Lua::new();
        let fork = Rc::new(RefCell::new(ctx.borrow().fork_for_actor("late")));
        super::super::install_bindings(&actor, &fork).unwrap();
        actor.load("assert(time() == .25 and workspace.DistributedGameTime == time())").exec().unwrap();
        lua.load("setfpscap(20)").exec().unwrap();
        pump(0.015625);
        lua.load("assert(time() == .25)").exec().unwrap();
        pump(0.0625);
        lua.load("assert(time() == .328125 and stamp == time() and delta == .078125)").exec().unwrap();
        actor.load("assert(time() == .328125 and workspace.DistributedGameTime == time())").exec().unwrap();
    }

    #[test]
    fn frame_clock_tracks_admission_not_packets_or_fixed_ticks() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":98,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game",
                 "properties":{"FrameNumber":40}}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        // Scripts see FrameNumber 0 on a live client however many frames ran
        // (read on a real 0.751 client, 23 Dec 2026); the engine's own clock
        // still counts admitted frames.
        lua.load(r#"
            run = game:GetService("RunService")
            assert(run.FrameNumber == 0)
            ticks, frames = 0, {}
            run:BindToSimulation(function() ticks += 1 end)
            run.Heartbeat:Connect(function()
                assert(run.FrameNumber == 0)
                table.insert(frames, ticks)
            end)
            setfpscap(20)
        "#).exec().unwrap();
        assert_eq!(ctx.borrow().frame_clock.number.get(), 40);
        let started = Instant::now();
        let pump = |dt| {
            let report = step(&lua, &ctx, &scheduler, started, dt, Duration::from_millis(100)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
        };
        pump(0.02);
        assert_eq!(ctx.borrow().frame_clock.number.get(), 40);
        let actor = ctx.borrow().fork_for_actor("worker");
        pump(0.03);
        assert_eq!(actor.frame_clock.number.get(), 41);
        ctx.borrow_mut().sequence = 200;
        pump(0.05);
        assert_eq!(actor.frame_clock.number.get(), 42);
        lua.load(r#"
            assert(ticks == 6, tostring(ticks))
            assert(table.concat(frames, ",") == "3,6")
            assert(run.FrameNumber == 0)
        "#).exec().unwrap();
    }

    #[test]
    fn fixed_bindings_preserve_ticks_priority_and_disconnect_across_frame_rates() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            local run = game:GetService("RunService")
            order, anim, frames, once = "", 0, 0, 0
            run.PreSimulation:Connect(function() frames += 1 end)
            run:BindToSimulation(function(dt)
                assert(math.abs(dt - 1/60) < 1e-8)
                order ..= "a"
            end, nil, 100)
            run:BindToSimulation(function(dt)
                assert(math.abs(dt - 1/30) < 1e-8)
                order ..= "b"
            end, Enum.StepFrequency.Hz30)
            run:BindToSimulation(function() order ..= "c" end, nil, 3000)
            run:BindToAnimation(function(dt) anim += dt end, Enum.StepFrequency.Hz15)
            local connection
            connection = run:BindToAnimation(function()
                once += 1
                connection:Disconnect()
            end)
        "#).exec().unwrap();
        let started = Instant::now();
        for dt in [1./30., 1./120., 1./60., 1./120.] {
            let report = step(&lua, &ctx, &scheduler, started, dt, Duration::from_millis(50)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
        }
        lua.load(r#"
            assert(order == "acabcacabc", order)
            assert(frames == 4 and once == 1)
            assert(math.abs(anim - 1/15) < 1e-8)
        "#).exec().unwrap();
    }

    #[test]
    fn catch_up_observes_binding_changes_before_scheduling_the_next_tick() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        let tasks = scheduler.clone();
        lua.globals().set("active", lua.create_function(move |_, ()| {
            Ok(scheduler::snapshot(&tasks).active_tasks)
        }).unwrap()).unwrap();
        lua.load(r#"
            local run = game:GetService("RunService")
            local first
            later = 0
            first = run:BindToSimulation(function()
                peak = active()
                first:Disconnect()
                run:BindToSimulation(function() later += 1 end, Enum.StepFrequency.Hz30)
            end)
        "#).exec().unwrap();
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1., Duration::from_millis(200)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        lua.load("assert(peak==1, tostring(peak)); assert(later==29, tostring(later))").exec().unwrap();
        assert!(lua.app_data_ref::<FrameAdmission>().unwrap().callbacks.is_empty());
        assert!(lua.app_data_ref::<PrePhysicsThreads>().unwrap().0.is_empty());
        // The next tick falls due immediately (59 ticks elapsed since binding).
        // With no budget, queue that one and carry the rest without spawning.
        step(&lua, &ctx, &scheduler, Instant::now(), 0.1, Duration::ZERO).unwrap();
        assert_eq!(scheduler::snapshot(&scheduler).active_tasks, 1);
        assert_eq!(lua.app_data_ref::<FrameAdmission>().unwrap().pending_ticks, [0, 5]);
        for _ in 0..2 {
            let report = step(&lua, &ctx, &scheduler, Instant::now(), 0., Duration::from_millis(100)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
        }
        lua.load("assert(later==32, tostring(later))").exec().unwrap();
        assert_eq!(lua.app_data_ref::<FrameAdmission>().unwrap().pending_ticks, [0, 0]);
    }

    #[test]
    fn unfinished_frame_callbacks_drain_before_admitting_another_frame() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
                }),
                None,
            )
            .unwrap(),
        ));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.globals()
            .set(
                "native_work",
                lua.create_function(|_, ()| {
                    std::thread::sleep(Duration::from_millis(3));
                    Ok(())
                })
                .unwrap(),
            )
            .unwrap();
        lua.load(
            r#"
            counts={}; ordinary=0
            for i=1,8 do
                counts[i]=0
                game:GetService('RunService').PreSimulation:Connect(function()
                    native_work(); counts[i]+=1
                end)
            end
            task.spawn(function() ordinary=ordinary+1 end)
        "#,
        )
        .exec()
        .unwrap();
        for _ in 0..50 {
            let report = step(
                &lua,
                &ctx,
                &scheduler,
                Instant::now(),
                0.01,
                Duration::from_millis(2),
            )
            .unwrap();
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            assert!(scheduler::snapshot(&scheduler).active_tasks <= 9);
        }
        lua.load("assert(ordinary==1); for _,n in counts do assert(n>=3) end")
            .exec()
            .unwrap();
    }

    #[test]
    fn voluntarily_yielding_frame_callbacks_do_not_hold_frame_admission() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua,&ctx).unwrap();
        lua.load("count=0; game:GetService('RunService').Heartbeat:Connect(function() count+=1; task.wait(10) end)")
            .exec().unwrap();
        for _ in 0..4 {
            let report=step(&lua,&ctx,&scheduler,Instant::now(),0.01,Duration::from_millis(20)).unwrap();
            assert!(report.errors.is_empty());
        }
        lua.load("assert(count==4)").exec().unwrap();
    }

    #[test]
    fn earlier_phases_can_install_same_frame_handlers_and_waiters() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            local run = game:GetService("RunService")
            count = 0
            run.PreAnimation:Once(function()
                run.PreSimulation:Once(function()
                    count += 1
                    local dt = run.Heartbeat:Wait()
                    assert(dt == 0.125)
                    count += 10
                end)
            end)
        "#).exec().unwrap();
        for _ in 0..2 {
            let r = step(&lua, &ctx, &scheduler, Instant::now(), 0.125, Duration::from_millis(50)).unwrap();
            assert!(r.errors.is_empty(), "{r:?}");
            lua.load("assert(count == 11, count)").exec().unwrap();
        }
    }

    #[test]
    fn native_phase_overrun_does_not_starve_ordinary_tasks_or_heartbeat() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
                }),
                None,
            )
            .unwrap(),
        ));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.globals()
            .set(
                "native_overrun",
                lua.create_function(|_, ()| {
            // A native engine call cannot be interrupted mid-call. Deliberately
            // exceed the whole frame slice to exercise the starvation case.
            std::thread::sleep(Duration::from_millis(20));
            Ok(())
                })
                .unwrap(),
            )
            .unwrap();
        lua.load(
            r#"
            ordinary_count=0; simulation_count=0; heartbeat_count=0
            local run=game:GetService('RunService')
            run.PreAnimation:Connect(native_overrun)
            run.PreSimulation:Connect(function() simulation_count+=1 end)
            run.Heartbeat:Connect(function() heartbeat_count+=1 end)
            task.spawn(function() ordinary_count+=1 end)
        "#,
        )
        .exec()
        .unwrap();
        let report = step(
            &lua,
            &ctx,
            &scheduler,
            Instant::now(),
            1.0 / 60.0,
            Duration::from_millis(6),
        )
        .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.execution_time >= Duration::from_millis(20));
        lua.load(
            "assert(ordinary_count==1); assert(simulation_count==1); assert(heartbeat_count==1)",
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn phase_callbacks_do_not_wake_ordinary_waiters_early() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        lua.load("order={};task.defer(function() table.insert(order,'ordinary') end);task.delay(0,function() table.insert(order,'sleeper') end)").exec().unwrap();
        scheduler::step_phase(&lua, &scheduler, Duration::from_millis(30), || {
            scheduler::enqueue(
                &lua,
                lua.load("table.insert(order,'phase')").into_function()?,
                MultiValue::new(),
            )?;
            Ok(())
        })
        .unwrap();
        lua.load("assert(table.concat(order,',')=='phase')")
            .exec()
            .unwrap();
        scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(30));
        lua.load("assert(table.concat(order,',')=='phase,ordinary,sleeper')")
            .exec()
            .unwrap();
    }
    #[test]
    fn phase_enqueue_failure_restores_existing_and_partial_callback_queues() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        lua.load(
            "count=0;task.defer(function() count+=1 end);task.delay(0,function() count+=10 end)",
        )
        .exec()
        .unwrap();
        let result = scheduler::step_phase(&lua, &scheduler, Duration::ZERO, || {
            scheduler::enqueue(
                &lua,
                lua.load("count+=100").into_function()?,
                MultiValue::new(),
            )?;
            Err(mlua::Error::RuntimeError("enqueue failed".into()))
        });
        assert!(result.is_err());
        assert_eq!(scheduler::snapshot(&scheduler).active_tasks, 3);
        scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(30));
        lua.load("assert(count==111)").exec().unwrap();
    }

    #[test]
    fn render_stepped_and_stepped_callbacks_write_before_physics_and_heartbeat_does_not() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.globals().set("before_physics", lua.create_function(|lua, ()| Ok(writing_before_physics(lua))).unwrap()).unwrap();
        lua.load(r#"
            seen = {}
            local run = game:GetService("RunService")
            for _, name in {"RenderStepped", "PreRender", "Stepped", "PreSimulation", "PreAnimation", "Heartbeat", "PostSimulation"} do
                run[name]:Connect(function() seen[name] = before_physics() end)
            end
            run:BindToRenderStep("bound", 1, function() seen.bound = before_physics() end)
            task.spawn(function() while true do seen.task = before_physics() task.wait() end end)
            seen.outside = before_physics()
        "#).exec().unwrap();
        let started = Instant::now();
        for _ in 0..3 {
            step(&lua, &ctx, &scheduler, started, 1. / 60., Duration::from_millis(50)).unwrap();
        }
        lua.load(r#"
            for _, name in {"RenderStepped", "PreRender", "Stepped", "PreSimulation", "PreAnimation", "bound"} do
                assert(seen[name] == true, name)
            end
            for _, name in {"Heartbeat", "PostSimulation", "task", "outside"} do
                assert(seen[name] == false, name)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn fps_cap_validates_inputs_paces_frames_and_keeps_ordinary_tasks_live() {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &serde_json::json!({
                    "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
                        {"id":"game","class_name":"DataModel","name":"game"},
                        {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
                    ]
                }),
                None,
            )
            .unwrap(),
        ));
        super::super::install_bindings(&lua, &ctx).unwrap();
        lua.load(
            r#"
            assert(getfpscap() == 60)
            assert(isexecutorclosure(setfpscap) and isexecutorclosure(getfpscap))
            assert(not pcall(setfpscap, -1))
            assert(not pcall(setfpscap, 0/0))
            assert(not pcall(setfpscap, math.huge))
            assert(not pcall(setfpscap, "60"))
            frames = 0
            last_dt = 0
            game:GetService("RunService").RenderStepped:Connect(function(dt)
                frames += 1
                last_dt = dt
            end)
            setfpscap(20)
            assert(getfpscap() == 20)
        "#,
        )
        .exec()
        .unwrap();

        let started = Instant::now();
        lua.load("spawned = 0; task.spawn(function() spawned += 1 end)")
            .exec()
            .unwrap();
        // 20 ms + 20 ms < 50 ms (20 FPS): ordinary tasks advance immediately, frame waits.
        step(
            &lua,
            &ctx,
            &scheduler,
            started,
            0.02,
            Duration::from_millis(20),
        )
        .unwrap();
        lua.load("assert(spawned == 1 and frames == 0)")
            .exec()
            .unwrap();
        step(
            &lua,
            &ctx,
            &scheduler,
            started,
            0.02,
            Duration::from_millis(20),
        )
        .unwrap();
        lua.load("assert(frames == 0)").exec().unwrap();
        // Crossing 50 ms admits the frame with the accumulated delta.
        step(
            &lua,
            &ctx,
            &scheduler,
            started,
            0.015,
            Duration::from_millis(20),
        )
        .unwrap();
        lua.load("assert(frames == 1 and math.abs(last_dt - 0.055) < 1e-6)")
            .exec()
            .unwrap();

        // Uncapping (`0`) removes the interval gate immediately.
        lua.load("setfpscap(0); assert(getfpscap() == 0)")
            .exec()
            .unwrap();
        assert_eq!(
            f64::from_bits(fps_cap_handle(&lua).unwrap().load(Ordering::Acquire)),
            0.0
        );
        step(
            &lua,
            &ctx,
            &scheduler,
            started,
            0.001,
            Duration::from_millis(20),
        )
        .unwrap();
        lua.load("assert(frames == 2)").exec().unwrap();
    }

    /// A world whose Workspace has `Enum.SignalBehavior` `behavior`
    /// (1: Immediate, 2: Deferred).
    fn frame_runtime(behavior: i64) -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&serde_json::json!({
            "version":1,"sequence":0,"services":{"RunService":"run","Workspace":"ws"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game",
                 "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":behavior}}}},
                {"id":"run","class_name":"RunService","name":"RunService","parent":"game"}
            ]
        }), None).unwrap()));
        super::super::install_bindings(&lua, &ctx).unwrap();
        (lua, ctx, scheduler)
    }

    fn frame_order(lua: &Lua) -> Vec<String> {
        lua.load("return order").eval::<Vec<String>>().unwrap()
    }

    #[test]
    fn a_frame_goes_on_after_the_simulation_in_roblox_order() {
        // Roblox's task scheduler documentation ("Scheduler priority"): the
        // PostSimulation event, the delayed threads that are due, the
        // Heartbeat event, and after input the render step. Rove ran
        // Heartbeat and the render step before the delayed threads.
        for behavior in [1, 2] {
            let (lua, ctx, scheduler) = frame_runtime(behavior);
            lua.load(r#"
                local run = game:GetService("RunService")
                order = {}
                local function note(name) return function() table.insert(order, name) end end
                run.RenderStepped:Connect(note("render"))
                run.Heartbeat:Connect(note("heartbeat"))
                run.PostSimulation:Connect(note("post"))
                run.Stepped:Connect(note("stepped"))
                run:BindToRenderStep("bound", Enum.RenderPriority.Camera.Value, note("bound"))
                task.delay(0, note("delayed"))
                task.spawn(function() task.wait() table.insert(order, "waited") end)
            "#).exec().unwrap();
            let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
            let order = frame_order(&lua);
            assert_eq!(order[..5], ["stepped", "post", "delayed", "waited", "heartbeat"], "{order:?}");
            // (Which of a RenderStepped listener and a bound render step runs
            // first is not checked here.)
            assert_eq!(order.len(), 7, "{order:?}");
            assert!(order[5..].contains(&"render".to_owned()) && order[5..].contains(&"bound".to_owned()), "{order:?}");
            assert_eq!((report.ready, report.sleeping), (0, 0));
        }
    }

    #[test]
    fn what_one_stage_of_a_frame_defers_runs_before_the_next_stage() {
        // Each stage is a resumption point of its own (Roblox's "Deferred
        // engine events"): a deferred thread and a deferred event handler run
        // at the end of the stage that queued them. With one queue for the
        // whole frame they all ran after the last stage.
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            local run = game:GetService("RunService")
            order = {}
            local changed = Instance.new("BindableEvent")
            changed.Event:Connect(function(name) table.insert(order, name .. " event") end)
            local function stage(name)
                return function()
                    table.insert(order, name)
                    task.defer(function() table.insert(order, name .. " defer") end)
                    changed:Fire(name)
                end
            end
            run.PostSimulation:Connect(stage("post"))
            task.delay(0, stage("delayed"))
            run.Heartbeat:Connect(stage("heartbeat"))
            run:BindToRenderStep("bound", Enum.RenderPriority.Camera.Value, stage("bound"))
        "#).exec().unwrap();
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(frame_order(&lua).join(" | "), [
            "post", "post defer", "post event",
            "delayed", "delayed defer", "delayed event",
            "heartbeat", "heartbeat defer", "heartbeat event",
            "bound", "bound defer", "bound event",
        ].join(" | "));
    }

    #[test]
    fn a_render_step_listener_never_runs_for_an_object_a_resumed_thread_destroyed() {
        // Fluent's acrylic blur: a listener on the camera redraws a Part's
        // Mesh, and the Part's Destroying handler disconnects the listener.
        // The player scripts move the camera in every render step; the
        // library destroys the Part from a thread that waited. The listener
        // the render step queued ran after that thread, before the deferred
        // Destroying handler: 'Mesh is not a valid member of Part "Body"'.
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            local run = game:GetService("RunService")
            local camera = Instance.new("NumberValue")
            local body = Instance.new("Folder")
            body.Name = "Body"
            local mesh = Instance.new("Folder")
            mesh.Name = "Mesh"
            mesh.Parent = body
            body.Parent = workspace
            drawn, failed = 0, 0
            local connection = camera:GetPropertyChangedSignal("Value"):Connect(function()
                if pcall(function() return body.Mesh end) then drawn += 1 else failed += 1 end
            end)
            body.Destroying:Connect(function() connection:Disconnect() end)
            run:BindToRenderStep("camera", Enum.RenderPriority.Camera.Value, function() camera.Value += 1 end)
            task.spawn(function()
                task.wait()
                task.wait()
                body:Destroy()
            end)
        "#).exec().unwrap();
        for _ in 0..5 {
            let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
            assert!(report.errors.is_empty(), "{report:?}");
        }
        let (drawn, failed): (i64, i64) = lua.load("return drawn, failed").eval().unwrap();
        assert_eq!(failed, 0, "a listener ran for the destroyed object");
        assert!(drawn >= 1, "the listener never ran while the object was there");
    }

    #[test]
    fn a_call_destroy_left_pending_runs_in_its_stage_and_one_disconnect_left_pending_never_does() {
        // Roblox ("Deferred engine events"): Disconnect() drops the handler
        // calls still pending, the same as for immediate events; Destroy()
        // disconnects at once but still runs the pending ones. Both run where
        // their stage ends: here the delayed threads, before the Heartbeat.
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            local run = game:GetService("RunService")
            order = {}
            local destroyed = Instance.new("BindableEvent")
            local disconnected = Instance.new("BindableEvent")
            destroyed.Event:Connect(function(value) table.insert(order, "pending at Destroy: " .. value) end)
            local connection = disconnected.Event:Connect(function() table.insert(order, "pending at Disconnect") end)
            run.Heartbeat:Connect(function() table.insert(order, "heartbeat") end)
            task.delay(0, function()
                destroyed:Fire("ran")
                disconnected:Fire()
                connection:Disconnect()
                destroyed:Destroy()
                table.insert(order, "delayed")
            end)
        "#).exec().unwrap();
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(frame_order(&lua).join(" | "), "delayed | pending at Destroy: ran | heartbeat");
    }

    #[test]
    fn legacy_waits_resume_after_the_render_step_and_the_task_librarys_after_post_simulation() {
        // Roblox's resumption points ("Deferred engine events"): legacy
        // waiting scripts (wait, spawn, delay) come after the render step and
        // before the next PreAnimation; the task library's waiting scripts
        // come after PostSimulation, before Heartbeat.
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            local run = game:GetService("RunService")
            order = {}
            local function note(name) return function() table.insert(order, name) end end
            run.PreAnimation:Connect(note("preanimation"))
            run.Stepped:Connect(note("stepped"))
            run.PostSimulation:Connect(note("post"))
            run.Heartbeat:Connect(note("heartbeat"))
            run.RenderStepped:Connect(note("render"))
            spawn(note("legacy spawn"))
            delay(0, note("legacy delay"))
            task.spawn(function()
                wait()
                table.insert(order, "legacy wait")
                task.defer(note("legacy defer"))
            end)
            -- A legacy wait inside a coroutine the script resumed itself.
            coroutine.wrap(function() wait() table.insert(order, "legacy wait in a coroutine") end)()
            task.delay(0.03, note("delayed"))
            task.spawn(function() task.wait(0.03) table.insert(order, "waited") end)
        "#).exec().unwrap();
        // The legacy functions wait two 60 Hz frames at least.
        std::thread::sleep(Duration::from_millis(45));
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(frame_order(&lua).join(" | "), [
            "preanimation", "stepped", "post", "delayed", "waited", "heartbeat", "render",
            "legacy spawn", "legacy delay", "legacy wait", "legacy wait in a coroutine", "legacy defer",
        ].join(" | "));
        assert_eq!((report.ready, report.sleeping), (0, 0));
        // The next frame begins with PreAnimation.
        lua.load("order = {}").exec().unwrap();
        step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert_eq!(frame_order(&lua)[0], "preanimation");
    }

    #[test]
    fn what_was_queued_before_the_frame_runs_ahead_of_the_post_simulation_event() {
        // A Roblox client applies what it received before the frame's first
        // resumption point (replication receive, then PreAnimation), so the
        // handlers of a received change, a WaitForChild that change answers
        // and what they defer all run before the PostSimulation event. Once
        // the frame had stages they ran after its listeners, with the
        // delayed threads.
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            local run = game:GetService("RunService")
            order = {}
            run.PostSimulation:Connect(function() table.insert(order, "post") end)
            task.delay(0, function() table.insert(order, "delayed") end)
            local folder = Instance.new("Folder")
            folder.Parent = workspace
            task.spawn(function()
                folder:WaitForChild("Arrived")
                table.insert(order, "arrived")
            end)
            local received = Instance.new("BindableEvent")
            received.Event:Connect(function()
                table.insert(order, "handler")
                task.defer(function() table.insert(order, "handler defer") end)
            end)
            received:Fire()
            local child = Instance.new("Folder")
            child.Name = "Arrived"
            child.Parent = folder
        "#).exec().unwrap();
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(frame_order(&lua).join(" | "), "handler | handler defer | arrived | post | delayed");
    }

    #[test]
    fn a_legacy_wait_resumes_after_the_handlers_of_what_was_queued_before_the_frame() {
        // A thread resumed from wait() runs after the work that was queued
        // before the frame (the handlers of a received packet are), as it
        // did when every sleeper woke at the frame's end: ahead of them it
        // would see what the packet changed before the scripts that keep
        // track of it did. (Where a real client puts its legacy resumption
        // relative to replication receive was not checked.)
        let (lua, ctx, scheduler) = frame_runtime(2);
        lua.load(r#"
            order = {}
            task.spawn(function() wait() table.insert(order, "legacy wait") end)
        "#).exec().unwrap();
        std::thread::sleep(Duration::from_millis(45));
        lua.load("task.defer(function() table.insert(order, 'queued before the frame') end)").exec().unwrap();
        let report = step(&lua, &ctx, &scheduler, Instant::now(), 1. / 60., Duration::from_millis(100)).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(frame_order(&lua).join(" | "), "queued before the frame | legacy wait");
    }
}
