//! Two copies of one world take the same random script writes and received
//! updates, then the same animated Bone.Transform, and flush their joints.
//! One keeps the simulation flush's inputs (attachment frames and whether
//! each sits right on a part) across header changes; the other reads every
//! input afresh for each flush. Every follower's frame and every joint error
//! must come out the same in both: whatever writes an attachment's frame or
//! moves it in the hierarchy must reach the kept inputs.
use super::*;
use std::time::{Duration, Instant};

fn node(id: &str, class: &str, parent: &str, properties: Json) -> Json {
    json!({"id": id, "class_name": class, "name": id, "parent": parent, "received_creation_complete": true,
        "properties": properties})
}

fn cf(position: [f64; 3]) -> Json {
    json!({"$cframe": {"position": position, "rotation_id": 2}})
}

fn part(id: &str, parent: &str, position: [f64; 3], anchored: bool) -> Json {
    node(id, "Part", parent, json!({"Anchored": anchored, "Size": {"$vector3": [1, 1, 1]}, "CFrame": cf(position)}))
}

const SOCKETS: [&str; 6] = ["x", "y", "w", "z", "spine", "bn2"];

/// A (anchored) carries a Bone, spine, holding attachment x. A kinematic
/// AnimationConstraint drives B from x to y; a RigidConstraint holds C to B
/// (w on B, z on C). Acc, F and the Bone bn2 on B are places to move
/// attachments to; Q is an unrelated part whose headers change.
fn world() -> mlua::Result<(Lua, WorldRef, Rc<RefCell<crate::rust_host::scheduler::Scheduler>>)> {
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        node("Acc", "Accessory", "ws", json!({})),
        node("F", "Folder", "ws", json!({})),
        part("A", "ws", [0., 4., 0.], true),
        part("B", "ws", [3., 5., 0.], false),
        part("C", "ws", [3., 5., 2.], false),
        part("Q", "ws", [9., 4., 9.], true),
        node("spine", "Bone", "A", json!({"CFrame": cf([3., 0., 0.])})),
        node("x", "Attachment", "spine", json!({"CFrame": cf([0., 1., 0.])})),
        node("y", "Attachment", "B", json!({"CFrame": cf([0., 0., 0.])})),
        node("bn2", "Bone", "B", json!({"CFrame": cf([0., 0.5, 0.])})),
        node("w", "Attachment", "B", json!({"CFrame": cf([0., 0., 1.])})),
        node("z", "Attachment", "C", json!({"CFrame": cf([0., 0., -1.])})),
        node("j", "AnimationConstraint", "B", json!({"Attachment0": {"$ref": "x"}, "Attachment1": {"$ref": "y"},
            "Enabled": true, "IsKinematic": true})),
        node("rc", "RigidConstraint", "B", json!({"Attachment0": {"$ref": "w"}, "Attachment1": {"$ref": "z"},
            "Enabled": true}))
    ]});
    let world = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(crate::rust_host::scheduler::Scheduler::new()));
    crate::rust_host::scheduler::install(&lua, &sched)?;
    crate::rust_host::install_bindings(&lua, &world)?;
    lua.load(r#"
        I = {}
        for _, d in game:GetDescendants() do I[d.Name] = d end
    "#).exec()?;
    Ok((lua, world, sched))
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
    fn coordinate(&mut self) -> f64 {
        self.below(9) as f64 - 4.
    }
}

enum Step {
    Script(String),
    Receive(Json),
}

fn random_step(rng: &mut Rng, sequence: u64) -> Step {
    let s = rng.pick(&SOCKETS);
    let (x, y, z) = (rng.coordinate(), rng.coordinate(), rng.coordinate());
    let v = format!("Vector3.new({x}, {y}, {z})");
    let unit = rng.pick(&["Vector3.xAxis", "Vector3.yAxis", "Vector3.zAxis", "Vector3.new(1, 1, 0).Unit"]);
    let set = |id: &str, key: &str, value: Json| {
        Step::Receive(json!({"kind": "set", "sequence": sequence, "id": id, "fields": {(key): value}}))
    };
    match rng.below(24) {
        0 => Step::Script(format!("I.{s}.Position = {v}")),
        1 => Step::Script(format!("I.{s}.CFrame = CFrame.Angles({x} / 4, {y} / 4, 0) + {v}")),
        2 => Step::Script(format!("I.{s}.Orientation = Vector3.new({}, {}, 0)", x * 20., y * 20.)),
        3 => Step::Script(format!("I.{s}.Axis = {unit}")),
        4 => Step::Script(format!("I.{s}.SecondaryAxis = {unit}")),
        5 => Step::Script(format!("I.{s}.WorldPosition = {v}")),
        6 => Step::Script(format!("I.{s}.WorldCFrame = CFrame.new({v}) * CFrame.Angles(0, {z} / 4, 0)")),
        7 => Step::Script(format!("I.{s}.WorldOrientation = Vector3.new(0, {}, {})", y * 20., z * 20.)),
        8 => Step::Script(format!("I.{s}.WorldAxis = {unit}")),
        9 => Step::Script(format!("I.{s}.Rotation = Vector3.new({}, 0, {})", x * 20., z * 20.)),
        10 => Step::Script(format!("I.x.Parent = I.{}", rng.pick(&["spine", "A", "Acc", "F", "C"]))),
        11 => Step::Script(format!("I.y.Parent = I.{}", rng.pick(&["B", "bn2", "F"]))),
        12 => Step::Script(format!("I.{} = I.{}", rng.pick(&["z.Parent", "w.Parent"]), rng.pick(&["C", "B", "bn2", "A"]))),
        13 => Step::Script(format!("I.spine.Parent = I.{}", rng.pick(&["A", "C", "Q"]))),
        // Header changes elsewhere: a name, a move, a part made and removed.
        14 => Step::Script(format!("I.Q.Name = 'Q{}'", rng.below(5))),
        15 => Step::Script(format!("I.Q.Parent = I.{}", rng.pick(&["ws", "F"]).replace("ws", "A.Parent"))),
        16 => Step::Script("local p = Instance.new('Part', workspace) p.Anchored = true p:Destroy()".into()),
        17 => Step::Script(format!("local c = I.{s}:Clone() if c then c.Parent = I.Q end")),
        18 => set(s, "CFrame", cf([x, y, z])),
        19 => set(s, "Position", json!({"$vector3": [x, y, z]})),
        20 => set(rng.pick(&["x", "y", "z"]), "Parent", json!({"$ref": rng.pick(&["spine", "A", "B", "C", "bn2", "Acc"])})),
        21 => set("Q", "Name", json!(format!("Q{}", rng.below(5)))),
        22 => Step::Script(format!("I.bn2.Transform = CFrame.new(0, {y} / 4, 0)")),
        _ => Step::Script(format!("I.j.Attachment0 = I.{}", rng.pick(&["x", "w", "bn2"]))),
    }
}

fn digest(lua: &Lua, ctx: &WorldRef) -> mlua::Result<String> {
    let errors = ctx.borrow_mut().effects.remove("joint_pose_errors")
        .map_or(0, |rows| rows.as_array().map_or(0, Vec::len));
    let frames: String = lua.load(r#"
        local out = {}
        for _, name in {"B", "C"} do
            local c = {I[name].CFrame:GetComponents()}
            for i, v in c do c[i] = string.format("%.4f", v) end
            table.insert(out, name .. " " .. table.concat(c, " "))
        end
        return table.concat(out, "\n")
    "#).eval()?;
    Ok(format!("{frames}\nerrors {errors}"))
}

fn run(lua: &Lua, ctx: &WorldRef, sched: &Rc<RefCell<crate::rust_host::scheduler::Scheduler>>,
    step: &Step, transform: f64, fresh: bool) -> mlua::Result<String> {
    let outcome = match step {
        Step::Script(source) => match lua.load(source.as_str()).exec() {
            Ok(()) => "ok".to_owned(),
            Err(error) => format!("error {error}"),
        },
        Step::Receive(action) => {
            let sequence = action["sequence"].as_u64().unwrap();
            let delta = json!({"version": 1, "delta": true, "sequence": sequence, "actions": [action]});
            match world::apply_delta_with_lua(lua, ctx, &delta, None) {
                Ok(()) => "ok".to_owned(),
                Err(error) => format!("error {error}"),
            }
        }
    };
    let _ = crate::rust_host::scheduler::step(lua, sched, Instant::now(), Duration::from_secs(1));
    lua.load(format!("if I.spine then I.spine.Transform = CFrame.new({transform}, 0, 0) end")).exec()?;
    if fresh {
        state(lua, ctx)?.borrow_mut().inputs = solver::Inputs::default();
    }
    flush(lua, ctx)?;
    Ok(format!("{outcome}\n{}", digest(lua, ctx)?))
}

#[test]
fn kept_flush_inputs_pose_as_fresh_reads_do() -> mlua::Result<()> {
    for round in 0..8u64 {
        let kept = world()?;
        let fresh = world()?;
        let mut rng = Rng(0x2545_f491_4f6c_dd1d ^ (round + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (mut moved, mut last) = (0, String::new());
        for index in 0..150u64 {
            let step = random_step(&mut rng, 2 + index);
            let transform = (index % 7) as f64 / 2.;
            let ours = run(&kept.0, &kept.1, &kept.2, &step, transform, false)?;
            let theirs = run(&fresh.0, &fresh.1, &fresh.2, &step, transform, true)?;
            let label = match &step {
                Step::Script(source) => source.clone(),
                Step::Receive(action) => action.to_string(),
            };
            assert_eq!(ours, theirs, "round {round} step {index}: {label}");
            let frames = ours.lines().skip(1).collect::<Vec<_>>().join("\n");
            moved += usize::from(frames != last);
            last = frames;
        }
        // The flush posed the followers: the comparison is not of two idle worlds.
        assert!(moved >= 20, "round {round}: {moved} moved");
    }
    Ok(())
}
