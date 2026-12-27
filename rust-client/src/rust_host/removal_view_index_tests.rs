//! A run VM preemption cut keeps every received removal since it started
//! (`removal_view`): in a busy game that is thousands (Jailbreak's main
//! LocalScript was cut for 18 s of its init while about 200 instances a
//! second left). Reading `Parent` of an instance without one, which every
//! ancestor walk does at the DataModel, must not cost a pass over them all:
//! that made such a run hundreds of times slower and ran it into "Script
//! timeout: exhausted allowed execution time". Each instance also reads as
//! its first removal after the reading run started.
use super::{
    removal_view,
    scheduler::{self, Scheduler, SchedulerRef},
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const MODELS: u64 = 2000;

/// An Immediate place with `MODELS` models in Workspace, each holding a part.
fn runtime() -> (Lua, WorldRef, SchedulerRef) {
    let snapshot = json!({"version":1,"sequence":3,
        "services":{"Players":"players","CollectionService":"cs","Workspace":"ws","RunService":"run"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","server_owned":true,
         "properties":{"SignalBehavior":{"$enum":{"type":"SignalBehavior","value":0}}}},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"cs","class_name":"CollectionService","name":"CollectionService","parent":"game","properties":{},"server_owned":true},
        {"id":"deep","class_name":"Folder","name":"Deep","parent":"ws","properties":{},"server_owned":true},
        {"id":"leaf","class_name":"Part","name":"Leaf","parent":"deep","properties":{},"server_owned":true}
    ]});
    let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    let mut actions: Vec<Json> = Vec::new();
    for n in 0..MODELS {
        actions.push(json!({"kind":"create","sequence":4 + 2 * n,"node":{"id":format!("m{n}"),"class_name":"Model",
            "name":format!("M{n}"),"parent":"ws","properties":{},"server_owned":true}}));
        actions.push(json!({"kind":"create","sequence":5 + 2 * n,"node":{"id":format!("m{n}p"),"class_name":"Part",
            "name":"P","parent":format!("m{n}"),"properties":{},"server_owned":true}}));
    }
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":3 + 2 * MODELS,
        "actions":actions}), None).unwrap();
    let tick = lua.create_function(|_, ()| {
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
    }).unwrap();
    lua.globals().set("slow_tick", tick).unwrap();
    (lua, ctx, sched)
}

/// One receipt taking out models `from..to`, one removal each.
fn remove_models(lua: &Lua, ctx: &WorldRef, from: u64, to: u64) {
    let base = ctx.borrow().sequence;
    let actions: Vec<Json> = (from..to)
        .enumerate()
        .map(|(index, n)| json!({"kind":"remove","sequence":base + 1 + index as u64,"id":format!("m{n}")}))
        .collect();
    let last = base + (to - from);
    world::apply_delta_with_lua(lua, ctx, &json!({"version":1,"delta":true,"sequence":last,"actions":actions}), None)
        .unwrap();
}

fn drain(lua: &Lua, sched: &SchedulerRef) {
    for _ in 0..40 {
        scheduler::step(lua, sched, Instant::now() + Duration::from_secs(1), Duration::from_millis(200));
    }
}

fn global<T: mlua::FromLua>(lua: &Lua, name: &str) -> T {
    lua.globals().get::<T>(name).unwrap()
}

/// Ancestor walks and nil `Parent` reads of in-place instances, timed; then
/// how many held models (and their parts, by every ancestry query) read as
/// still in Workspace.
const WALKS: &str = r#"
    local leaf = workspace.Deep.Leaf
    local loose = Instance.new("Folder")
    local t0 = os.clock()
    for _ = 1, 2000 do
        assert(leaf:IsDescendantOf(workspace))
        assert(leaf:FindFirstAncestorOfClass("Workspace") == workspace)
        assert(loose.Parent == nil)
    end
    local spent = os.clock() - t0
    local placed = 0
    for model, part in held do
        if model.Parent == workspace and part.Parent == model and part:IsDescendantOf(workspace)
            and part:FindFirstAncestorOfClass("Workspace") == workspace
            and part:GetFullName() == "Workspace." .. model.Name .. ".P"
        then
            placed += 1
        end
    end
    return spent, placed
"#;

#[test]
fn a_run_cut_before_thousands_of_removals_walks_the_hierarchy_as_fast_as_a_new_run() {
    let (lua, ctx, sched) = runtime();
    lua.load(format!(r#"
        held, count = {{}}, 0
        for _, child in workspace:GetChildren() do
            if child:IsA("Model") then
                held[child] = child.P
                count += 1
            end
        end
        assert(count == {MODELS})
        local walks = function() {WALKS} end
        task.defer(function()
            cut_started = true
            for _ = 1, 12 do slow_tick() end
            cut_spent, cut_placed = walks()
        end)
        later = walks
    "#)).exec().unwrap();
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(2));
    assert!(global::<bool>(&lua, "cut_started"));
    assert!(global::<Option<f64>>(&lua, "cut_spent").is_none(), "the run must be cut by VM preemption");
    remove_models(&lua, &ctx, 0, MODELS);
    assert_eq!(removal_view::scope_count(&lua), MODELS as usize, "the cut run keeps every removal");
    // Only the models: a replicated removal leaves their parts under them.
    let (indexed, counted) = removal_view::kept_count(&lua);
    assert_eq!((indexed, counted), (MODELS as usize, MODELS as usize));
    drain(&lua, &sched);
    let cut: Option<f64> = global(&lua, "cut_spent");
    let cut = cut.expect("the cut run finished its walks (a pass over every kept removal per read timed it out)");
    // It started before every removal: each model is still in Workspace.
    assert_eq!(global::<i64>(&lua, "cut_placed"), MODELS as i64);
    // A run that starts now sees them gone, and walks with no old view.
    let (fresh, placed): (f64, i64) = lua.load("return later()").eval().unwrap();
    assert_eq!(placed, 0);
    // Generous for a loaded machine: a pass over the kept removals per read
    // took over a hundred times as long.
    assert!(
        cut < fresh * 20.0 + 0.25,
        "a cut run walked in {:.1} ms, a new one in {:.1} ms",
        cut * 1000.0,
        fresh * 1000.0
    );
}

#[test]
fn each_run_reads_an_instance_as_its_first_removal_after_the_run_started() {
    let (lua, ctx, sched) = runtime();
    lua.load(r#"
        log = {}
        m0, m1 = workspace.M0, workspace.M1
        local function seen(model)
            local part = model:FindFirstChild("P") or part_of[model]
            return (model.Parent and model.Parent.Name or "nil") .. "/" .. (part.Parent and part.Parent.Name or "nil")
        end
        part_of = {[m0] = m0.P, [m1] = m1.P}
        function look(who) table.insert(log, who .. " " .. seen(m0) .. " " .. seen(m1)) end
        task.defer(function()
            for _ = 1, 12 do slow_tick() end
            look("cut")
        end)
        workspace.ChildAdded:Connect(function() look("handler") end)
    "#).exec().unwrap();
    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(2));
    assert_eq!(lua.load("return #log").eval::<i64>().unwrap(), 0, "the run must be cut by VM preemption");
    remove_models(&lua, &ctx, 0, 1);
    // A handler queued after M0 left and before M1 did.
    let sequence = ctx.borrow().sequence + 1;
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":sequence,"actions":[
        {"kind":"create","sequence":sequence,"node":{"id":"sig","class_name":"Folder","name":"Signal","parent":"ws",
         "properties":{},"server_owned":true}}
    ]}), None).unwrap();
    remove_models(&lua, &ctx, 1, 2);
    let (indexed, counted) = removal_view::kept_count(&lua);
    assert_eq!(indexed, counted);
    assert_eq!(removal_view::scope_count(&lua), 2);
    drain(&lua, &sched);
    let log: String = lua.load("return table.concat(log, ' | ')").eval().unwrap();
    assert_eq!(log, "cut Workspace/M0 Workspace/M1 | handler nil/M0 Workspace/M1");
    // Nothing that can see them is left: the next receipt forgets both, and
    // the index with them.
    let sequence = ctx.borrow().sequence + 1;
    world::apply_delta_with_lua(&lua, &ctx, &json!({"version":1,"delta":true,"sequence":sequence,"actions":[]}), None)
        .unwrap();
    assert_eq!(removal_view::scope_count(&lua), 0);
    assert_eq!(removal_view::kept_count(&lua), (0, 0));
}
