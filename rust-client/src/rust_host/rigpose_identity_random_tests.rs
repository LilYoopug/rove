//! The rig posing fast paths (`pose_read` behind `pose_property` and the
//! joint solver's `frame`, and `AliasReads` behind `pose_components`) against
//! the paths they replaced, on a Motor6D rig and a constraint pair driven by
//! random script writes, received split observations (Position, Orientation,
//! Rotation and CFrame on their own, at newer and older sequences),
//! non-finite and out-of-range frames, and animated Transforms. Every read
//! either path makes is checked inside (see `rigpose_identity`): the same
//! JSON, frame bits or error text, and the same alias answers. Two copies of
//! the world take the same steps and must pose the same bits, so the checks
//! leave no state behind that a later read could see.
use super::*;
use crate::rust_host::rigpose_identity::count;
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

fn motor(id: &str, parent: &str, a: &str, b: &str, c0: [f64; 3]) -> Json {
    node(id, "Motor6D", parent, json!({"Part0": {"$ref": a}, "Part1": {"$ref": b},
        "C0": cf(c0), "C1": cf([0., 0., 0.]), "Enabled": true}))
}

const PARTS: [&str; 6] = ["T", "H", "L", "R", "B", "C"];
const MOTORS: [&str; 3] = ["neck", "left", "right"];

/// A rig (anchored T with motors to H, L and R; R hangs off L) in a model,
/// and a kinematic AnimationConstraint from anchored A's attachment x to B,
/// with a RigidConstraint holding C to B.
/// `projected`: the received nodes live in a projected view (as a live
/// session's do), and the world holds stubs over it.
fn world(projected: bool) -> mlua::Result<(Lua, WorldRef, Rc<RefCell<crate::rust_host::scheduler::Scheduler>>)> {
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        node("M", "Model", "ws", json!({})),
        part("T", "M", [0., 3., 0.], true),
        part("H", "M", [0., 4.5, 0.], false),
        part("L", "M", [-1.5, 3., 0.], false),
        part("R", "M", [-3., 3., 0.], false),
        motor("neck", "T", "T", "H", [0., 1.5, 0.]),
        motor("left", "T", "T", "L", [-1.5, 0., 0.]),
        motor("right", "L", "L", "R", [-1.5, 0., 0.]),
        part("A", "ws", [0., 4., 6.], true),
        part("B", "ws", [3., 5., 6.], false),
        part("C", "ws", [3., 5., 8.], false),
        node("x", "Attachment", "A", json!({"CFrame": cf([0., 1., 0.])})),
        node("y", "Attachment", "B", json!({"CFrame": cf([0., 0., 0.])})),
        node("w", "Attachment", "B", json!({"CFrame": cf([0., 0., 1.])})),
        node("z", "Attachment", "C", json!({"CFrame": cf([0., 0., -1.])})),
        node("j", "AnimationConstraint", "B", json!({"Attachment0": {"$ref": "x"}, "Attachment1": {"$ref": "y"},
            "Enabled": true, "IsKinematic": true})),
        node("rc", "RigidConstraint", "B", json!({"Attachment0": {"$ref": "w"}, "Attachment1": {"$ref": "z"},
            "Enabled": true}))
    ]});
    let world = if projected {
        use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
        let schema = rove_client_core::schema::Schema {
            version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
            strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
        };
        let store = rove_client_core::world::WorldStore::from_snapshot(&snapshot).unwrap();
        let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, std::collections::HashMap::new()).unwrap());
        let mut empty = snapshot.clone();
        empty["nodes"] = json!([]);
        world::World::from_snapshot(&empty, Some(&view)).unwrap()
    } else {
        world::World::from_snapshot(&snapshot, None).unwrap()
    };
    let world = Rc::new(RefCell::new(world));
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
        // Mostly small steps, with fractions that do not round evenly.
        (self.below(17) as f64 - 8.) * 0.37
    }
}

enum Step {
    Script(String),
    Receive(Json),
}

fn random_step(rng: &mut Rng, sequence: u64) -> Step {
    let p = rng.pick(&PARTS);
    let m = rng.pick(&MOTORS);
    let (x, y, z) = (rng.coordinate(), rng.coordinate(), rng.coordinate());
    let v = format!("Vector3.new({x}, {y}, {z})");
    // A received field can arrive newer or older than what the part holds.
    let at = if rng.below(4) == 0 { sequence.saturating_sub(1 + rng.below(6) as u64) } else { sequence };
    let set = |id: &str, key: &str, value: Json| {
        Step::Receive(json!({"kind": "set", "sequence": at, "id": id, "fields": {(key): value}}))
    };
    let pair = |id: &str, key: &str, value: Json| Step::Receive(json!({"kind": "set", "sequence": at, "id": id,
        "fields": {"CFrame": cf([x, z, y]), (key): value}}));
    match rng.below(25) {
        0 => Step::Script(format!("I.{p}.Position = {v}")),
        1 => Step::Script(format!("I.{p}.CFrame = CFrame.Angles({x} / 4, {y} / 4, {z} / 5) + {v}")),
        2 => Step::Script(format!("I.{p}.Orientation = Vector3.new({}, {}, {})", x * 20., y * 20., z * 7.)),
        3 => Step::Script(format!("I.{p}.Rotation = Vector3.new({}, 0, {})", x * 20., z * 20.)),
        4 => Step::Script(format!("I.{m}.Transform = CFrame.Angles({x} / 3, {y} / 3, 0) + {v} / 5")),
        5 => Step::Script(format!("I.{m}.C0 = CFrame.new({v}) * CFrame.Angles(0, {z} / 4, 0)")),
        6 => Step::Script(format!("I.{m}.C1 = CFrame.Angles({x} / 9, 0, 0)")),
        // Non-finite and out-of-range poses, which the frame readers refuse.
        7 => Step::Script(format!("I.{m}.Transform = CFrame.new(0/0, {y}, 0)")),
        8 => Step::Script(format!("I.{p}.CFrame = CFrame.new({x}, 1e39, {z})")),
        9 => Step::Script(format!("I.{p}.Anchored = {}", rng.below(2) == 0)),
        10 => Step::Script(format!("I.x.CFrame = CFrame.new({v})")),
        11 => Step::Script(format!("I.j.Transform = CFrame.new({v} / 3)")),
        12 | 13 => set(p, "Position", json!({"$vector3": [x, y, z]})),
        14 => set(p, "Orientation", json!({"$vector3": [x * 20., y * 20., z * 9.]})),
        15 => set(p, "Rotation", json!({"$vector3": [x * 11., y * 20., z * 20.]})),
        16 | 17 => set(p, "CFrame", cf([x, y, z])),
        18 => set(p, "CFrame", json!({"$cframe": {"position": [x, y, z], "rotation": [
            0.6, -0.8, 0., 0.8, 0.6, 0., 0., 0., 1.]}})),
        19 => set(p, "Position", json!({"$vector3": [x, 1e300, z]})),
        20 => set(m, "C0", cf([x, y, z])),
        // A frame and an alias in one update: the same revision for both.
        21 => pair(p, "Position", json!({"$vector3": [x, y, z]})),
        22 => pair(p, "Orientation", json!({"$vector3": [x * 20., y * 20., 0.]})),
        23 => pair(p, "Rotation", json!({"$vector3": [0., y * 20., z * 20.]})),
        _ => Step::Script(format!("local q = I.{p}:Clone() if q then q.Parent = workspace q:Destroy() end")),
    }
}

fn digest(lua: &Lua, ctx: &WorldRef) -> mlua::Result<String> {
    let errors = ctx.borrow_mut().effects.remove("joint_pose_errors")
        .map_or(0, |rows| rows.as_array().map_or(0, Vec::len));
    let mut out = String::new();
    for id in PARTS.iter().chain(&["A"]) {
        // Through the solver's own reader, and through what a script reads.
        let frame = frame(ctx, id, "CFrame").map(|f| {
            f.p.iter().chain(&f.r).map(|v| format!("{:016x}", v.to_bits())).collect::<Vec<_>>().join(" ")
        });
        let json = pose_property(ctx, id, "CFrame").map(|v| v.to_string());
        let size = pose_property(ctx, id, "Size").map(|v| v.to_string());
        let aliases = crate::rust_host::geometry::pose_components(&ctx.borrow(), id, true);
        out += &format!("{id} {frame:?} {json:?} {size:?} {aliases:?}\n");
    }
    let scripted: String = lua.load(r#"
        local out = {}
        for _, name in {"T", "H", "L", "R", "B", "C"} do
            local p = I[name]
            local c = {p.CFrame:GetComponents()}
            for i, v in c do c[i] = string.format("%.17g", v) end
            table.insert(out, name .. " " .. table.concat(c, " ") .. " " .. tostring(p.Position)
                .. " " .. tostring(p.Orientation) .. " " .. tostring(p.Rotation))
        end
        for _, name in {"neck", "left", "right"} do
            local c = {I[name].Transform:GetComponents()}
            for i, v in c do c[i] = string.format("%.17g", v) end
            table.insert(out, name .. " " .. table.concat(c, " "))
        end
        return table.concat(out, "\n")
    "#).eval()?;
    Ok(format!("{out}{scripted}\nerrors {errors}"))
}

fn run(lua: &Lua, ctx: &WorldRef, sched: &Rc<RefCell<crate::rust_host::scheduler::Scheduler>>,
    step: &Step, transform: f64) -> mlua::Result<String> {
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
    lua.load(format!("I.neck.Transform = I.neck.Transform * CFrame.Angles(0, {transform} / 10, 0)")).exec()?;
    flush(lua, ctx)?;
    Ok(format!("{outcome}\n{}", digest(lua, ctx)?))
}

#[test]
fn rig_pose_fast_paths_answer_as_the_old_paths_do() -> mlua::Result<()> {
    let before = ["pose_property", "frame", "independent", "split"].map(count);
    let mut moved = 0;
    for round in 0..8u64 {
        let projected = round % 2 == 1;
        let one = world(projected)?;
        let two = world(projected)?;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (round + 1).wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut last = String::new();
        for index in 0..150u64 {
            let step = random_step(&mut rng, 2 + index);
            let transform = (index % 5) as f64;
            let ours = run(&one.0, &one.1, &one.2, &step, transform)?;
            let theirs = run(&two.0, &two.1, &two.2, &step, transform)?;
            let label = match &step {
                Step::Script(source) => source.clone(),
                Step::Receive(action) => action.to_string(),
            };
            assert_eq!(ours, theirs, "round {round} (projected {projected}) step {index}: {label}");
            moved += usize::from(ours != last);
            last = ours;
        }
    }
    let after = ["pose_property", "frame", "independent", "split"].map(count);
    let checked: Vec<u64> = after.iter().zip(before).map(|(a, b)| a - b).collect();
    // Every path was exercised, the split branch included, on posed rigs.
    assert!(checked.iter().all(|&n| n >= 100), "checked reads {checked:?}");
    assert!(moved >= 200, "{moved} steps changed a pose");
    eprintln!("checked reads (pose_property, frame, independent, split): {checked:?}; {moved} steps changed a pose");
    Ok(())
}

/// Times the frame and alias reads the solver makes for every part, old path
/// against new, on the rig after a run of random steps (so parts carry split
/// observations). Run with `--ignored --nocapture`; meaningful in an
/// optimised build.
#[test]
#[ignore]
fn rig_pose_read_benchmark() -> mlua::Result<()> {
    use crate::rust_host::rigpose_identity::unchecked;
    for projected in [false, true] {
    eprintln!("projected {projected}");
    let (lua, ctx, sched) = world(projected)?;
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for index in 0..60u64 {
        let step = random_step(&mut rng, 2 + index);
        run(&lua, &ctx, &sched, &step, (index % 5) as f64)?;
    }
    let ids: Vec<&str> = PARTS.iter().chain(&["A"]).copied().collect();
    let rounds = 20_000;
    let time = |label: &str, f: &dyn Fn(&str)| {
        let start = Instant::now();
        for _ in 0..rounds {
            for id in &ids { f(id); }
        }
        let per = start.elapsed().as_nanos() as f64 / (rounds * ids.len()) as f64;
        eprintln!("{label}: {per:.0} ns per part");
        per
    };
    unchecked(|| {
        let old_frame = time("frame, old", &|id| {
            std::hint::black_box(pose_property_unshared(&ctx, id, "CFrame").and_then(|v| Frame::decode_shorthand(&v)).ok());
        });
        let new_frame = time("frame, new", &|id| { std::hint::black_box(frame(&ctx, id, "CFrame").ok()); });
        let old_alias = time("pose_components, old", &|id| {
            let w = ctx.borrow();
            let (data, projected) = (world::local_data(&w, id), w.nodes.projected(id));
            let newer = |key| crate::rust_host::movement::part_aliases_unshared(data, projected, key);
            std::hint::black_box((newer("Position"), newer("Orientation") || newer("Rotation")));
        });
        let new_alias = time("pose_components, new", &|id| {
            std::hint::black_box(crate::rust_host::geometry::pose_components(&ctx.borrow(), id, true));
        });
        eprintln!("speed-up: frame {:.2}x, pose_components {:.2}x", old_frame / new_frame, old_alias / new_alias);
    });
    }
    Ok(())
}
