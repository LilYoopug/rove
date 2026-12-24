//! Two copies of one world take the same random script writes and received
//! batches. One keeps the inputs received batches read between them, the
//! other reads every input afresh for each batch (`FRESH_INPUTS`), as before
//! they were kept. Every part's frame and speed, every Changed event and
//! every script error must come out the same in both.
use super::*;
use crate::rust_host::scheduler::{self, Scheduler};
use std::time::{Duration, Instant};

fn part_node(id: &str, class: &str, parent: &str, size: [f64; 3], position: [f64; 3]) -> Json {
    json!({"id": id, "class_name": class, "name": id, "parent": parent, "received_creation_complete": true,
        "properties": {"Anchored": false, "Massless": false, "RootPriority": 0,
            "Size": {"$vector3": size},
            "CFrame": {"$cframe": {"position": position, "rotation_id": 2}}}})
}

fn attachment(id: &str, class: &str, parent: &str, position: [f64; 3]) -> Json {
    json!({"id": id, "class_name": class, "name": id, "parent": parent, "received_creation_complete": true,
        "properties": {"CFrame": {"$cframe": {"position": position, "rotation_id": 2}}}})
}

fn node(id: &str, class: &str, parent: &str, properties: Json) -> Json {
    json!({"id": id, "class_name": class, "name": id, "parent": parent, "received_creation_complete": true,
        "properties": properties})
}

fn cf(position: [f64; 3]) -> Json {
    json!({"$cframe": {"position": position, "rotation_id": 2}})
}

const PARTS: [&str; 6] = ["A", "B", "C", "D", "E", "St"];
const ATTACHMENTS: [&str; 7] = ["a0", "a1", "a2", "bn", "a3", "a4", "aS"];

/// One assembly of every joint kind the receipt inputs serve: A holds B by a
/// RigidConstraint, B holds C by a WeldConstraint, C holds the Seat St by a
/// RigidConstraint from an attachment under a Bone, A holds D by a Weld and
/// D holds E by a Motor6D. B and C sit in a Model; Acc is an empty Accessory.
fn world() -> mlua::Result<(Lua, WorldRef, Rc<RefCell<Scheduler>>)> {
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        node("M", "Model", "ws", json!({})),
        node("Acc", "Accessory", "ws", json!({})),
        part_node("A", "Part", "ws", [4., 1., 2.], [0., 4., 0.]),
        part_node("B", "Part", "M", [2., 1., 1.], [0., 4., -2.]),
        part_node("C", "Part", "M", [1., 1., 1.], [0., 4., -3.]),
        part_node("D", "Part", "ws", [1., 2., 1.], [2., 4., 0.]),
        part_node("E", "Part", "ws", [1., 1., 1.], [3., 4., 0.]),
        part_node("St", "Seat", "ws", [2., 1., 2.], [0., 4., -4.]),
        attachment("a0", "Attachment", "A", [0., 0., -1.]),
        attachment("a1", "Attachment", "B", [0., 0., 1.]),
        attachment("a2", "Attachment", "B", [0., 0., 3.]),
        attachment("bn", "Bone", "C", [0., 0., -0.25]),
        attachment("a3", "Attachment", "bn", [0., 0., -0.25]),
        attachment("a4", "Attachment", "C", [0., 0., -0.5]),
        attachment("aS", "Attachment", "St", [0., 0., 0.5]),
        node("rc", "RigidConstraint", "A", json!({"Attachment0": {"$ref": "a0"}, "Attachment1": {"$ref": "a1"}, "Enabled": true})),
        node("wc", "WeldConstraint", "C", json!({"Part0Internal": {"$ref": "B"}, "Part1Internal": {"$ref": "C"},
            "Enabled": true, "CFrame0": cf([0., 0., -1.])})),
        node("rc3", "RigidConstraint", "C", json!({"Attachment0": {"$ref": "a3"}, "Attachment1": {"$ref": "aS"}, "Enabled": true})),
        node("w", "Weld", "D", json!({"Part0": {"$ref": "A"}, "Part1": {"$ref": "D"}, "Enabled": true,
            "C0": cf([2., 0., 0.]), "C1": cf([0., 0., 0.])})),
        node("m", "Motor6D", "E", json!({"Part0": {"$ref": "D"}, "Part1": {"$ref": "E"}, "Enabled": true,
            "C0": cf([1., 0., 0.]), "C1": cf([0., 0., 0.]), "Transform": cf([0., 0., 0.])}))
    ]});
    let world = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    crate::rust_host::install_bindings(&lua, &world)?;
    // Stable handles (names change below) and a record of every Changed event.
    lua.load(r#"
        I, events = {}, {}
        for _, d in game:GetDescendants() do I[d.Name] = d end
        for _, name in {"A", "B", "C", "D", "E", "St"} do
            I[name].Changed:Connect(function(key) table.insert(events, name .. "." .. key) end)
        end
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

/// One step for both worlds: a Lua chunk a script runs, or a received batch.
enum Step {
    Script(String),
    Receive(Vec<Json>),
}

fn random_step(rng: &mut Rng, next: &mut u64, made: &mut Vec<String>) -> Step {
    *next += 1;
    let sequence = *next;
    let part = rng.pick(&PARTS);
    let socket = rng.pick(&ATTACHMENTS);
    let flag = rng.below(2) == 1;
    let (x, y, z) = (rng.coordinate(), rng.coordinate(), rng.coordinate());
    let set = |id: &str, key: &str, value: Json| {
        Step::Receive(vec![json!({"kind": "set", "sequence": sequence, "id": id, "fields": {(key): value}})])
    };
    match rng.below(34) {
        0 => Step::Script(format!("I.{part}.Anchored = {flag}")),
        1 => Step::Script(format!("I.{part}.Massless = {flag}")),
        2 => Step::Script(format!("I.{part}.RootPriority = {}", rng.below(3) as i64 - 1)),
        3 => Step::Script(format!("I.{part}.Size = Vector3.new({}, {}, {})", 1 + rng.below(5), 1 + rng.below(3), 1 + rng.below(5))),
        4 => Step::Script(format!("I.{part}.Name = '{}'", rng.pick(&["HumanoidRootPart", "Torso", part]))),
        5 => Step::Script(format!("I.{} = I.{}", rng.pick(&["B.Parent", "M.Parent", "C.Parent"]), rng.pick(&["Acc", "M", "A.Parent"]))),
        6 => Step::Script(format!("I.{socket}.Position = Vector3.new({x}, {y}, {z})")),
        7 => Step::Script(format!("I.{socket}.CFrame = CFrame.Angles({x} / 4, {y} / 4, 0) + Vector3.new({z}, 0, 0)")),
        8 => Step::Script(format!("I.rc.Attachment1 = I.{}", rng.pick(&["a1", "a2"]))),
        9 => Step::Script(format!("I.rc3.Attachment0 = I.{}", rng.pick(&["a3", "a4"]))),
        10 => Step::Script(format!("I.a3.Parent = I.{}", rng.pick(&["bn", "C"]))),
        11 => Step::Script(format!("I.bn.Transform = CFrame.new({x} / 2, 0, 0)")),
        12 => Step::Script(format!("I.w.C0 = CFrame.new({x}, {y} / 2, 0)")),
        13 => Step::Script(format!("I.m.Transform = CFrame.Angles(0, {x} / 4, 0)")),
        14 => Step::Script(format!("I.wc.Enabled = {flag}")),
        15 => set(part, "Anchored", json!(flag)),
        16 => set(part, "Size", json!({"$vector3": [1 + rng.below(5), 1 + rng.below(3), 1 + rng.below(5)]})),
        17 => set(part, "Massless", json!(flag)),
        18 => set(part, "Color", json!({"$color3": [x.abs() / 4., y.abs() / 4., 0.5]})),
        19 => set(socket, "CFrame", cf([x, y, z])),
        20 => set("rc", "Attachment1", json!({"$ref": rng.pick(&["a1", "a2"])})),
        21 => set(part, "AssemblyLinearVelocity", json!({"$vector3": [x, y, z]})),
        22 => set(rng.pick(&["B", "M", "a3"]), "Parent", json!({"$ref": rng.pick(&["Acc", "M", "ws", "bn", "C"])})),
        23 => set(part, "Name", json!(rng.pick(&["HumanoidRootPart", "Torso", part]))),
        24 => set(part, "RootPriority", json!(rng.below(3) as i64 - 1)),
        25 => set("w", "C0", cf([x, y / 2., 0.])),
        26 => match rng.below(3) {
            0 => Step::Script("I.St.Parent = if I.St.Parent then nil else I.A.Parent".into()),
            1 => Step::Script("local c = I.C:Clone() c.Name = 'Copy' c.Parent = I.M".into()),
            _ => Step::Script(format!("I.rc3.Attachment1 = if {flag} then I.aS else I.a0")),
        },
        // A new part welded to one of the rig's, the way a server builds onto
        // an assembly; and the removal of an earlier one.
        27 => {
            *next += 1;
            let (new, weld) = (format!("N{sequence}"), format!("Nw{sequence}"));
            made.push(new.clone());
            let size = [1. + rng.below(6) as f64, 1., 1. + rng.below(6) as f64];
            Step::Receive(vec![
                json!({"kind": "create", "sequence": sequence, "node": part_node(&new, "Part", "ws", size, [x, 4. + y, z])}),
                json!({"kind": "create", "sequence": sequence + 1, "node": node(&weld, "Weld", &new, json!({
                    "Part0": {"$ref": part}, "Part1": {"$ref": new}, "Enabled": true,
                    "C0": cf([x, y, z]), "C1": cf([0., 0., 0.])}))}),
            ])
        }
        28 if !made.is_empty() => {
            let gone = made.swap_remove(rng.below(made.len()));
            Step::Receive(vec![json!({"kind": "destroy", "sequence": sequence, "id": gone})])
        }
        // Most steps move a part, the way a server moves assemblies.
        _ => {
            let target = match rng.below(4) {
                0 if !made.is_empty() => made[rng.below(made.len())].clone(),
                _ => part.to_owned(),
            };
            set(&target, "CFrame", cf([x * 3., 4. + y, z * 3.]))
        }
    }
}

fn digest(lua: &Lua) -> mlua::Result<String> {
    lua.load(r#"
        local out = {}
        local names = {"A", "B", "C", "D", "E", "St"}
        local made = {}
        for _, child in workspace:GetChildren() do
            if child:IsA("BasePart") and string.match(child.Name, "^N%d+$") then
                I[child.Name] = child
                table.insert(made, child.Name)
            end
        end
        table.sort(made)
        for _, name in made do table.insert(names, name) end
        for _, name in names do
            local p = I[name]
            local c = {p.CFrame:GetComponents()}
            for i, v in c do c[i] = string.format("%.4f", v) end
            local v = p.AssemblyLinearVelocity
            table.insert(out, string.format("%s %s | %.4f %.4f %.4f", name, table.concat(c, " "), v.X, v.Y, v.Z))
        end
        -- Assembly events of one write come in no set order (in both worlds).
        table.sort(events)
        table.insert(out, "events " .. table.concat(events, ","))
        events = {}
        return table.concat(out, "\n")
    "#).eval()
}

fn run(lua: &Lua, world: &WorldRef, sched: &Rc<RefCell<Scheduler>>, step: &Step) -> mlua::Result<String> {
    let outcome = match step {
        Step::Script(source) => match lua.load(source.as_str()).exec() {
            Ok(()) => "ok".to_owned(),
            Err(error) => format!("error {error}"),
        },
        Step::Receive(actions) => {
            let sequence = actions.iter().filter_map(|a| a["sequence"].as_u64()).max().unwrap();
            let delta = json!({"version": 1, "delta": true, "sequence": sequence, "actions": actions});
            match world::apply_delta_with_lua(lua, world, &delta, None) {
                Ok(()) => "ok".to_owned(),
                Err(error) => format!("error {error}"),
            }
        }
    };
    let report = scheduler::step(lua, sched, Instant::now(), Duration::from_secs(1));
    Ok(format!("{outcome} {:?}\n{}", report.errors, digest(lua)?))
}

#[test]
fn kept_receipt_inputs_pose_and_report_as_fresh_reads_do() -> mlua::Result<()> {
    for round in 0..6u64 {
        let kept = world()?;
        let fresh = world()?;
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (round + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
        let (mut sequence, mut made) = (1, Vec::new());
        let (mut applied, mut moved, mut last) = (0, 0, String::new());
        for index in 0..120 {
            let mut step = random_step(&mut rng, &mut sequence, &mut made);
            // A batch often carries several updates at once.
            if let Step::Receive(actions) = &mut step {
                for _ in 0..rng.below(4).saturating_sub(1) {
                    if let Step::Receive(more) = random_step(&mut rng, &mut sequence, &mut made) {
                        actions.extend(more);
                    }
                }
            }
            let ours = run(&kept.0, &kept.1, &kept.2, &step)?;
            received::FRESH_INPUTS.with(|fresh| fresh.set(true));
            let theirs = run(&fresh.0, &fresh.1, &fresh.2, &step);
            received::FRESH_INPUTS.with(|fresh| fresh.set(false));
            let label = match &step {
                Step::Script(source) => source.clone(),
                Step::Receive(actions) => Json::from(actions.clone()).to_string(),
            };
            assert_eq!(ours, theirs?, "round {round} step {index}: {label}");
            // The frames, not the outcome line or the events.
            let frames = ours.lines().skip(1).filter(|line| !line.starts_with("events")).collect::<Vec<_>>().join("\n");
            if matches!(step, Step::Receive(_)) {
                applied += usize::from(ours.starts_with("ok []"));
                moved += usize::from(frames != last);
            }
            last = frames;
        }
        // The kept inputs were used: the comparison is not of two fresh worlds.
        assert!(state(&kept.0, &kept.1)?.borrow().received.reads > 0);
        // Most batches apply, and many of them move the rig.
        assert!(applied >= 40 && moved >= 25, "round {round}: {applied} applied, {moved} moved");
    }
    Ok(())
}
