//! `sync_movers` keeps its last "no mover drives the local character" answer
//! until something it read changes. After every edit below, a search that
//! ignores the kept answer must agree with what was reported.
use super::*;
use crate::rust_host::world::World;
use serde_json::json;

fn runtime() -> (Lua, WorldRef) {
    runtime_with(json!({"Character":{"$ref":"char"}}))
}

fn runtime_with(player: Json) -> (Lua, WorldRef) {
    let snapshot = json!({"version":1,"sequence":10,"local_player":"player",
    "services":{"Workspace":"ws","Players":"players"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"LocalPlayer","parent":"players","properties":player},
        {"id":"char","class_name":"Model","name":"Character","parent":"ws","properties":{}},
        {"id":"hum","class_name":"Humanoid","name":"Humanoid","parent":"char","properties":{"Health":100,"MaxHealth":100}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(crate::rust_host::scheduler::Scheduler::new()));
    crate::rust_host::scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::signals::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    crate::rust_host::numeric::install(&lua).unwrap();
    crate::rust_host::enums::install(&lua).unwrap();
    crate::rust_host::cframe::install(&lua).unwrap();
    crate::rust_host::movement::install(&lua, &world).unwrap();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    (lua, world)
}

fn searches() -> usize {
    SEARCHES.with(std::cell::Cell::get)
}

/// Run `edit`, the refresh a frame runs, then check that a search without the
/// kept answer finds nothing new. Returns how many mover reports the edit and
/// refresh queued.
fn step(lua: &Lua, world: &WorldRef, edit: &str) -> usize {
    world.borrow_mut().effects.remove("movement_intents");
    lua.load(edit).exec().unwrap();
    sync_movers(lua, world, false).unwrap();
    let reports = |w: &WorldRef| {
        w.borrow().effects.get("movement_intents").and_then(Json::as_array).map_or(0, |rows| {
            rows.iter().filter(|row| row["kind"] == "BodyMoverVelocity").count()
        })
    };
    let queued = reports(world);
    *lua.app_data_ref::<QuietMovers>().unwrap().0.borrow_mut() = None;
    sync_movers(lua, world, true).unwrap();
    assert_eq!(reports(world), queued, "a kept answer hid a change: {edit}");
    // Keep the answer the fresh search left for the next step.
    queued
}

const SETUP: &str = r#"
    local char = game:GetService("Players").LocalPlayer.Character
    root = Instance.new("Part")
    root.Name = "HumanoidRootPart"
    root.Parent = char
    char.PrimaryPart = root
    far = Instance.new("Part", workspace)
    far.CFrame = CFrame.new(40, 0, 0)
    gyro = Instance.new("BodyGyro", far)
    gyro.MaxTorque = Vector3.new(0, math.huge, 0)
    farAtt = Instance.new("Attachment", far)
    lv = Instance.new("LinearVelocity", workspace)
    lv.Attachment0 = farAtt
    lv.MaxForce = math.huge
    lv.VectorVelocity = Vector3.new(5, 0, 0)
    folder = Instance.new("Folder", far)
    nested = Instance.new("Attachment", folder)
    vf = Instance.new("VectorForce", workspace)
    vf.Attachment0 = nested
    vf.ApplyAtCenterOfMass = true
    vf.Force = Vector3.new(0, 5000, 0)
    gui = Instance.new("ScreenGui", workspace)
    label = Instance.new("TextLabel", gui)
"#;

#[test]
fn kept_quiet_answer_survives_unrelated_edits_and_yields_to_each_input() {
    let (lua, world) = runtime();
    assert_eq!(step(&lua, &world, SETUP), 0);
    let before = searches();
    // GUI writes, poses of other parts and of the root, and edits of parts
    // no mover acts through change nothing.
    for edit in [
        "label.Text = 'hello'",
        "label.TextSize = 20",
        "far.CFrame = CFrame.new(41, 0, 0)",
        "root.CFrame = CFrame.new(0, 5, 0)",
        "far.Transparency = 0.5",
        "Instance.new('Part', workspace).Name = 'debris'",
    ] {
        assert_eq!(step(&lua, &world, edit), 0, "{edit}");
    }
    assert_eq!(searches(), before + 6, "only the fresh searches ran");

    // Each way a mover can come to act on the character is seen.
    for (on, off) in [
        ("folder.Parent = root", "folder.Parent = far"),
        ("farAtt.Parent = root", "farAtt.Parent = far"),
        ("gyro.Parent = root", "gyro.Parent = far"),
        ("weld = Instance.new('WeldConstraint', workspace) weld.Part0 = root weld.Part1 = far",
            "weld:Destroy()"),
        ("loose = Instance.new('Attachment') lv2 = Instance.new('LinearVelocity', workspace) \
          lv2.Attachment0 = loose lv2.MaxForce = math.huge lv2.VectorVelocity = Vector3.new(0, 0, 3)",
            ""),
        ("loose.Parent = root", "lv2:Destroy()"),
    ] {
        let reported = step(&lua, &world, on);
        if on.starts_with("loose =") {
            assert_eq!(reported, 0, "an unparented attachment drives nothing");
            continue;
        }
        assert!(reported > 0, "{on}");
        step(&lua, &world, off);
        assert_eq!(step(&lua, &world, "label.Text = 'quiet'"), 0, "{off}");
    }

    // A new root: the old one destroyed, and a part already driven, named
    // like it, moved into the character (the Humanoid finds it by name).
    assert_eq!(step(&lua, &world, r#"
        character = root.Parent
        spare = Instance.new("Part", workspace)
        Instance.new("BodyVelocity", spare)
        root:Destroy()
        spare.Name = "HumanoidRootPart"
    "#), 0);
    assert!(step(&lua, &world, "spare.Parent = character") > 0);
}

#[test]
fn kept_answer_follows_the_players_character() {
    let (lua, world) = runtime();
    assert_eq!(step(&lua, &world, SETUP), 0);
    // Another model with a driven root becomes the character.
    let reported = step(&lua, &world, r#"
        local other = Instance.new("Model", workspace)
        local hrp = Instance.new("Part")
        hrp.Name = "HumanoidRootPart"
        hrp.Parent = other
        other.PrimaryPart = hrp
        Instance.new("Humanoid", other)
        local push = Instance.new("BodyVelocity", hrp)
        push.Velocity = Vector3.new(0, 0, 9)
        game:GetService("Players").LocalPlayer.Character = other
    "#);
    assert!(reported > 0);
}

#[test]
fn kept_answer_follows_a_character_found_by_name() {
    // A capture that holds no Player.Character: the character is the
    // Workspace model named like the player (world::character_named_for), so
    // a model that arrives with that name brings its driven root along
    // without any edit of the player or of a kept character.
    let (lua, world) = runtime_with(json!({}));
    assert_eq!(step(&lua, &world, r#"
        far = Instance.new("Part", workspace)
        Instance.new("BodyGyro", far)
        Instance.new("Part", workspace).Name = "debris"
    "#), 0);
    let reported = step(&lua, &world, r#"
        local model = Instance.new("Model")
        model.Name = "LocalPlayer"
        local hrp = Instance.new("Part")
        hrp.Name = "HumanoidRootPart"
        hrp.Parent = model
        Instance.new("Humanoid", model)
        local push = Instance.new("BodyVelocity", hrp)
        push.Velocity = Vector3.new(0, 0, 9)
        model.Parent = workspace
    "#);
    assert!(reported > 0);
    // Gone again, then back: each arrival is seen from a kept answer.
    step(&lua, &world, "workspace.LocalPlayer:Destroy()");
    assert_eq!(step(&lua, &world, "workspace.debris.Name = 'rubble'"), 0);
    assert!(step(&lua, &world, r#"
        local again = Instance.new("Model")
        again.Name = "LocalPlayer"
        local hrp = Instance.new("Part")
        hrp.Name = "HumanoidRootPart"
        hrp.Parent = again
        Instance.new("BodyVelocity", hrp).Velocity = Vector3.new(4, 0, 0)
        again.Parent = workspace
    "#) > 0);
}

#[test]
fn a_reported_drive_is_read_without_searching_first() {
    let (lua, world) = runtime();
    assert_eq!(step(&lua, &world, SETUP), 0);
    assert!(step(&lua, &world, "gyro.Parent = root") > 0);
    // While the gyro drives the character every refresh reads the movers as
    // before; a search for "any mover here" would only repeat that walk.
    let before = searches();
    assert_eq!(step(&lua, &world, "label.Text = 'driven'"), 0);
    assert_eq!(searches(), before);
    // Once it stops, the next refresh searches and keeps its answer again.
    step(&lua, &world, "gyro.Parent = far");
    let quiet = searches();
    assert_eq!(step(&lua, &world, "label.Text = 'quiet'"), 0);
    assert_eq!(searches(), quiet + 1, "only the fresh search ran");
}
