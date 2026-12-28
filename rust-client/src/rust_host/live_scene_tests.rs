//! The scene stream against fixture worlds: snapshots in parts, deltas from
//! the logs, culling, budgets, characters, meshes and the exactly-once
//! acknowledgements (rust_host::live_scene).
use super::live_scene::{asset_id, Caps, Focus, Include, Settings, Tracker, View};
use super::world::{World, WorldRef};
use crate::scene_format::{self as format, part_flags, LightKind, MeshKind, Record, Scene, Shape};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc, time::Duration};

fn setup_with(extra: Vec<serde_json::Value>) -> (Lua, WorldRef) {
    let lua = Lua::new();
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
        json!({"id":"ps","class_name":"Players","name":"Players","parent":"game","properties":{}}),
        json!({"id":"player","class_name":"Player","name":"tester","parent":"ps","properties":{"DisplayName":"Tester"}}),
        json!({"id":"light","class_name":"Lighting","name":"Lighting","parent":"game","properties":{"ClockTime":14,"Brightness":3}}),
        json!({"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{}}),
    ];
    nodes.extend(extra);
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version":1,"sequence":1,
                "services":{"Workspace":"ws","Players":"ps","Lighting":"light","ReplicatedStorage":"rs"},
                "local_player":"player",
                "nodes": nodes,
            }),
            None,
        )
        .unwrap(),
    ));
    super::install_bindings(&lua, &world).unwrap();
    (lua, world)
}

fn setup() -> (Lua, WorldRef) {
    setup_with(Vec::new())
}

fn run(lua: &Lua, source: &str) {
    lua.load(source).exec().unwrap();
}

fn settings(focus: Focus, radius: f32) -> Settings {
    Settings { radius, max_parts: 6000, focus, include: Include::default(), caps: Caps::default() }
}

/// A viewer: pulls, applies each frame to a `Scene` and acknowledges it.
struct Viewer {
    tracker: Tracker,
    view: View,
    scene: Scene,
    ack: u64,
    generation: u32,
}

impl Viewer {
    fn new(settings: Settings) -> Self {
        Viewer { tracker: Tracker::new(), view: View::new(settings), scene: Scene::new(), ack: 0, generation: 1 }
    }

    /// One pull with `max_bytes`; the frame is applied and acknowledged.
    fn pull_with(&mut self, world: &WorldRef, max_bytes: usize) -> (format::Frame, super::live_scene::Built) {
        self.tracker.refresh(world, Duration::from_secs(5));
        let built = self.view.pull(&mut self.tracker, world, self.ack, max_bytes, self.generation, Duration::from_secs(5));
        let frame = format::decode(&built.bytes).unwrap();
        self.scene.apply(&frame);
        self.ack = built.cursor;
        (frame, built)
    }

    fn pull(&mut self, world: &WorldRef) -> format::Frame {
        self.pull_with(world, 1 << 20).0
    }

    /// Pulls until the worker has nothing more for now.
    fn settle(&mut self, world: &WorldRef) -> usize {
        for n in 1..=200 {
            let (frame, _) = self.pull_with(world, 1 << 20);
            if !frame.more() {
                return n;
            }
        }
        panic!("the stream never settled");
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.scene.parts.values().map(|p| p.name.clone()).collect();
        names.sort_by_key(|n| (n.len(), n.clone()));
        names
    }

    fn part(&self, name: &str) -> &format::ScenePart {
        self.scene.parts.values().find(|p| p.name == name).unwrap_or_else(|| panic!("{name} is not in view"))
    }
}

fn part_records(frame: &format::Frame) -> Vec<&Record> {
    frame
        .records
        .iter()
        .filter(|r| matches!(r, Record::PartNew { .. } | Record::PartPose { .. } | Record::PartLook { .. } | Record::PartMesh { .. } | Record::PartDel { .. }))
        .collect()
}

const ROW: &str = r#"
    for i = 1, 50 do
        local p = Instance.new("Part")
        p.Name = "P" .. i
        p.Anchored = true
        p.Position = Vector3.new(i * 10, 0, 0)
        p.Parent = workspace
    end
"#;

#[test]
fn the_first_frame_holds_the_parts_within_the_radius_and_the_lighting() {
    let (lua, world) = setup();
    run(&lua, ROW);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    let frame = viewer.pull(&world);
    assert!(frame.reset(), "a new view starts with RESET");
    viewer.settle(&world);
    // Default parts are 4x1.2x2 (bounding radius 2.32): P10 at 100 studs is in, P11 at 110 is not.
    assert_eq!(viewer.names(), (1..=10).map(|i| format!("P{i}")).collect::<Vec<_>>());
    let p3 = viewer.part("P3");
    assert_eq!(p3.pose.position, [30.0, 0.0, 0.0]);
    assert_eq!(p3.look.shape, Shape::Block);
    assert_eq!(p3.look.size, [4.0, 1.2, 2.0]);
    assert_ne!(p3.look.flags & part_flags::ANCHORED, 0);
    assert_eq!(viewer.scene.lighting.clock_time, 14.0);
    assert_eq!(viewer.scene.lighting.brightness, 3.0);
    assert_eq!(viewer.scene.focus, Some(([0.0; 3], 100.0)));
    // Its instance is the world's id (the explorer's).
    assert!(world.borrow().nodes.is_live(&p3.instance));
}

#[test]
fn moves_recolours_and_removals_send_only_what_changed() {
    let (lua, world) = setup();
    run(&lua, ROW);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    let quiet = viewer.pull(&world);
    assert!(part_records(&quiet).is_empty(), "nothing changed: {:?}", quiet.records);

    run(&lua, "workspace.P1.Position = Vector3.new(10, 5, 0)");
    let moved = viewer.pull(&world);
    let records = part_records(&moved);
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(matches!(records[0], Record::PartPose { .. }));
    assert_eq!(viewer.part("P1").pose.position, [10.0, 5.0, 0.0]);

    run(&lua, "workspace.P2.Color = Color3.new(1, 0, 0)");
    let recoloured = viewer.pull(&world);
    let records = part_records(&recoloured);
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(matches!(records[0], Record::PartLook { .. }));
    assert_eq!(viewer.part("P2").look.color, [255, 0, 0]);

    run(&lua, "workspace.P3:Destroy()");
    let removed = viewer.pull(&world);
    let records = part_records(&removed);
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(matches!(records[0], Record::PartDel { .. }));
    assert!(!viewer.names().contains(&"P3".to_owned()));

    run(&lua, "workspace.P4.Name = 'Renamed'");
    viewer.pull(&world);
    assert!(viewer.names().contains(&"Renamed".to_owned()), "a rename sends the part anew");

    run(&lua, "local p = Instance.new('Part'); p.Name = 'New'; p.Position = Vector3.new(0, 3, 0); p.Parent = workspace");
    viewer.settle(&world);
    assert_eq!(viewer.part("New").pose.position, [0.0, 3.0, 0.0]);
}

#[test]
fn a_lost_reply_is_sent_again_and_a_wrong_ack_starts_over() {
    let (lua, world) = setup();
    run(&lua, ROW);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    run(&lua, "workspace.P1.Position = Vector3.new(10, 7, 0)");
    // A pull whose reply never arrives: the viewer applies nothing.
    viewer.tracker.refresh(&world, Duration::from_secs(5));
    let lost = viewer.view.pull(&mut viewer.tracker, &world, viewer.ack, 1 << 20, 1, Duration::from_secs(5));
    assert!(part_records(&format::decode(&lost.bytes).unwrap()).len() == 1);
    // It pulls again with the same ack: the same change comes again.
    let again = viewer.pull(&world);
    assert_eq!(part_records(&again).len(), 1, "{:?}", again.records);
    assert!(!again.reset());
    assert_eq!(viewer.part("P1").pose.position, [10.0, 7.0, 0.0]);
    // Then nothing is repeated.
    assert!(part_records(&viewer.pull(&world)).is_empty());

    // An ack the worker never sent: everything again, from RESET.
    viewer.ack = 9999;
    viewer.scene = Scene::new();
    let restarted = viewer.pull(&world);
    assert!(restarted.reset());
    viewer.settle(&world);
    assert_eq!(viewer.names().len(), 10);
}

#[test]
fn parts_leave_beyond_a_tenth_past_the_radius() {
    let (lua, world) = setup();
    run(&lua, "local p = Instance.new('Part'); p.Name = 'Edge'; p.Position = Vector3.new(95, 0, 0); p.Parent = workspace");
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    assert_eq!(viewer.names(), vec!["Edge"]);
    // 107 - 2.32 = 104.7: outside the radius, inside 110, so it stays.
    run(&lua, "workspace.Edge.Position = Vector3.new(107, 0, 0)");
    viewer.pull(&world);
    assert_eq!(viewer.names(), vec!["Edge"]);
    run(&lua, "workspace.Edge.Position = Vector3.new(115, 0, 0)");
    viewer.pull(&world);
    assert!(viewer.names().is_empty());
    // Coming back, it enters only within the radius.
    run(&lua, "workspace.Edge.Position = Vector3.new(105, 0, 0)");
    viewer.pull(&world);
    assert!(viewer.names().is_empty());
    run(&lua, "workspace.Edge.Position = Vector3.new(90, 0, 0)");
    viewer.pull(&world);
    assert_eq!(viewer.names(), vec!["Edge"]);
}

#[test]
fn a_big_snapshot_comes_in_parts_within_the_byte_budget() {
    let (lua, world) = setup();
    run(&lua, "for i = 1, 400 do local p = Instance.new('Part'); p.Name = 'Q' .. i; p.Position = Vector3.new(i % 20, math.floor(i / 20), 0); p.Parent = workspace end");
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 200.0));
    let mut pulls = 0;
    loop {
        pulls += 1;
        let (frame, built) = viewer.pull_with(&world, 16 * 1024);
        assert!(built.bytes.len() <= 16 * 1024);
        if !frame.more() {
            break;
        }
        assert!(pulls < 50);
    }
    assert!(pulls >= 2, "400 parts don't fit 16 KiB");
    assert_eq!(viewer.scene.parts.len(), 400);
}

#[test]
fn big_parts_are_culled_by_their_box_not_their_sphere() {
    let (lua, world) = setup();
    run(&lua, "local p = Instance.new('Part'); p.Name = 'Baseplate'; p.Size = Vector3.new(2048, 20, 2048); p.Position = Vector3.new(0, -10, 0); p.Parent = workspace");
    let mut near = Viewer::new(settings(Focus::Point([1100.0, 0.0, 0.0]), 100.0));
    near.settle(&world);
    assert_eq!(near.names(), vec!["Baseplate"], "76 studs from its edge");
    let mut far = Viewer::new(settings(Focus::Point([1200.0, 0.0, 0.0]), 100.0));
    far.settle(&world);
    assert!(far.names().is_empty(), "176 studs from its edge, though inside its bounding sphere");
}

#[test]
fn only_the_nearest_max_parts_are_sent() {
    let (lua, world) = setup();
    run(&lua, "for i = 1, 600 do local p = Instance.new('Part'); p.Name = 'R' .. i; p.Size = Vector3.new(1,1,1); p.Position = Vector3.new(i * 0.25, 0, 0); p.Parent = workspace end");
    let mut viewer = Viewer::new(Settings { radius: 400.0, max_parts: 500, focus: Focus::Point([0.0; 3]), include: Include::default(), caps: Caps::default() });
    viewer.settle(&world);
    let (_, built) = viewer.pull_with(&world, 1 << 20);
    assert_eq!(viewer.scene.parts.len(), 500);
    assert_eq!(built.stats.over_budget, 100);
    assert_eq!(built.stats.in_view, 500);
    assert!(viewer.names().contains(&"R1".to_owned()) && !viewer.names().contains(&"R600".to_owned()));
}

#[test]
fn hidden_parts_are_left_out_unless_they_belong_to_a_character() {
    let (lua, world) = setup();
    run(&lua, r#"
        local zone = Instance.new("Part"); zone.Name = "Zone"; zone.Transparency = 1; zone.Parent = workspace
        local m = Instance.new("Model"); m.Name = "Npc"
        local h = Instance.new("Humanoid"); h.Parent = m
        local root = Instance.new("Part"); root.Name = "HumanoidRootPart"; root.Transparency = 1; root.Position = Vector3.new(5, 3, 0); root.Parent = m
        m.Parent = workspace
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    assert_eq!(viewer.names(), vec!["HumanoidRootPart"]);
    run(&lua, "workspace.Zone.Transparency = 0.5");
    viewer.settle(&world);
    assert!(viewer.names().contains(&"Zone".to_owned()));
}

#[test]
fn characters_come_whole_with_their_records_out_to_four_times_the_radius() {
    let (lua, world) = setup();
    run(&lua, r#"
        local function character(name, x)
            local m = Instance.new("Model"); m.Name = name
            local h = Instance.new("Humanoid"); h.Parent = m
            for _, part in ipairs({"HumanoidRootPart", "Head", "Torso"}) do
                local p = Instance.new("Part"); p.Name = part; p.Position = Vector3.new(x, 3, 0); p.Parent = m
            end
            m.Parent = workspace
            return m, h
        end
        local me = character("tester", 0)
        game.Players.LocalPlayer.Character = me
        local bob, bobHumanoid = character("Bob", 300)
        bobHumanoid.Health = 40
        character("FarAway", 900)
    "#);
    let mut viewer = Viewer::new(settings(Focus::Character, 100.0));
    viewer.settle(&world);
    let chars: Vec<_> = viewer.scene.characters.values().collect();
    assert_eq!(chars.len(), 2, "{chars:?}");
    let me = viewer.scene.local_character().expect("the local character");
    assert_eq!(me.name, "tester");
    assert_eq!(me.display_name, "Tester");
    let bob = chars.iter().find(|c| c.name == "Bob").unwrap();
    assert!(!bob.local);
    assert_eq!(bob.health, 40.0);
    // Root and head are the parts' stream ids; every part names its character.
    let root = &viewer.scene.parts[&bob.root];
    assert_eq!((root.name.as_str(), root.group), ("HumanoidRootPart", bob.id));
    assert_eq!(viewer.scene.parts[&bob.head].name, "Head");
    assert_eq!(viewer.scene.parts.values().filter(|p| p.group == bob.id).count(), 3);
    assert!(viewer.scene.parts.values().filter(|p| p.group == bob.id).all(|p| p.look.flags & part_flags::CHARACTER != 0));
    assert!(viewer.scene.parts.values().filter(|p| p.group == me.id).all(|p| p.look.flags & part_flags::LOCAL_CHARACTER != 0));
    // The focus followed the local character's root.
    assert_eq!(viewer.scene.focus.unwrap().0, [0.0, 3.0, 0.0]);

    // Health changes are sent; a character that leaves goes with its parts.
    run(&lua, "workspace.Bob.Humanoid.Health = 10");
    viewer.pull(&world);
    let bob = viewer.scene.characters.values().find(|c| c.name == "Bob").unwrap();
    assert_eq!(bob.health, 10.0);
    run(&lua, "workspace.Bob:Destroy()");
    viewer.settle(&world);
    assert_eq!(viewer.scene.characters.len(), 1);
    assert_eq!(viewer.scene.parts.len(), 3);
}

#[test]
fn containers_moving_in_and_out_of_workspace_take_their_parts() {
    let (lua, world) = setup();
    run(&lua, r#"
        local folder = Instance.new("Folder"); folder.Name = "Map"
        for i = 1, 5 do local p = Instance.new("Part"); p.Name = "M" .. i; p.Position = Vector3.new(i, 0, 0); p.Parent = folder end
        folder.Parent = game.ReplicatedStorage
        _G.map = folder
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    assert!(viewer.names().is_empty());
    run(&lua, "_G.map.Parent = workspace");
    viewer.settle(&world);
    assert_eq!(viewer.names().len(), 5);
    run(&lua, "_G.map.Parent = game.ReplicatedStorage");
    viewer.settle(&world);
    assert!(viewer.names().is_empty());
}

#[test]
fn meshes_name_their_asset_and_kind() {
    let (lua, world) = setup_with(vec![
        json!({"id":"mp","class_name":"MeshPart","name":"Statue","parent":"ws","properties":{
            "MeshId":"rbxassetid://12345","TextureID":"http://www.roblox.com/asset/?id=678",
            "Size":{"$vector3":[4,8,2]},"MeshSize":{"$vector3":[2,4,1]},
            "CFrame":{"$cframe":{"position":[0,4,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}),
    ]);
    run(&lua, r#"
        local p = Instance.new("Part"); p.Name = "Hat"; p.Position = Vector3.new(0, 1, 0)
        local m = Instance.new("SpecialMesh"); m.MeshType = Enum.MeshType.FileMesh; m.Scale = Vector3.new(2, 2, 2); m.Parent = p
        p.Parent = workspace
        local b = Instance.new("Part"); b.Name = "Boxed"; b.Position = Vector3.new(0, 2, 0)
        Instance.new("BlockMesh", b).Scale = Vector3.new(1, 0.5, 1)
        b.Parent = workspace
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    let statue = viewer.part("Statue");
    assert_eq!(statue.look.shape, Shape::Mesh);
    let mesh = statue.mesh.expect("a MeshPart's mesh");
    assert_eq!((mesh.kind, mesh.mesh, mesh.texture, mesh.scale), (MeshKind::MeshPart, 12345, 678, [2.0, 2.0, 2.0]));
    let hat = viewer.part("Hat").mesh.expect("a SpecialMesh");
    assert_eq!((hat.kind, hat.mesh_type, hat.scale), (MeshKind::SpecialMesh, 5, [2.0, 2.0, 2.0]));
    let boxed = viewer.part("Boxed").mesh.expect("a BlockMesh");
    assert_eq!((boxed.kind, boxed.scale), (MeshKind::BlockMesh, [1.0, 0.5, 1.0]));
    assert!(viewer.view.meshes.contains(&12345), "the view remembers the meshes it sent");
    // A scale change is a new PartMesh; removing the mesh sends the part anew.
    run(&lua, "workspace.Hat.Mesh.Scale = Vector3.new(3, 3, 3)");
    viewer.pull(&world);
    assert_eq!(viewer.part("Hat").mesh.unwrap().scale, [3.0, 3.0, 3.0]);
    run(&lua, "workspace.Boxed.Mesh:Destroy()");
    viewer.settle(&world);
    assert!(viewer.part("Boxed").mesh.is_none());
}

#[test]
fn include_leaves_groups_out() {
    let (lua, world) = setup();
    run(&lua, ROW);
    let mut viewer = Viewer::new(Settings {
        radius: 100.0,
        max_parts: 6000,
        focus: Focus::Point([0.0; 3]),
        include: Include { parts: false, characters: true, lighting: false, camera: false },
        caps: Caps::default(),
    });
    let frame = viewer.pull(&world);
    assert!(part_records(&frame).is_empty());
    assert!(!frame.records.iter().any(|r| matches!(r, Record::Lighting(_) | Record::Sky(_) | Record::Atmosphere(_))));
}

#[test]
fn a_restart_starts_the_viewer_over() {
    let (lua, world) = setup();
    run(&lua, ROW);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    viewer.view.restart();
    viewer.generation = 2;
    let frame = viewer.pull(&world);
    assert!(frame.reset() && frame.generation == 2);
    viewer.settle(&world);
    assert_eq!(viewer.names().len(), 10);
}

#[test]
fn asset_ids_come_from_every_address_form() {
    assert_eq!(asset_id("rbxassetid://123"), 123);
    assert_eq!(asset_id(" rbxassetid://4567?x=1"), 4567);
    assert_eq!(asset_id("http://www.roblox.com/asset/?id=89"), 89);
    assert_eq!(asset_id("https://assetdelivery.roblox.com/v1/asset?id=77&version=2"), 77);
    assert_eq!(asset_id("990"), 990);
    assert_eq!(asset_id("rbxasset://fonts/torso.mesh"), 0);
    assert_eq!(asset_id(""), 0);
    assert_eq!(asset_id("12a"), 0);
    assert_eq!(asset_id("rbxassetid://99999999999999999999999"), 0);
}

/// 6000 parts in view and 40 characters walking: how long a pull of the
/// deltas takes on the owner thread (debug builds are several times slower
/// than the worker's release build; the live test measures that).
#[test]
fn deltas_of_a_busy_scene_stay_cheap() {
    let (lua, world) = setup();
    run(&lua, r#"
        for i = 1, 6000 do
            local p = Instance.new("Part"); p.Anchored = true
            p.Position = Vector3.new((i % 80) * 3, 0, math.floor(i / 80) * 3)
            p.Parent = workspace
        end
        _G.walkers = {}
        for c = 1, 40 do
            local m = Instance.new("Model"); m.Name = "W" .. c
            Instance.new("Humanoid", m)
            for _, name in ipairs({"HumanoidRootPart", "Head", "UpperTorso", "LowerTorso", "LeftFoot", "RightFoot"}) do
                local p = Instance.new("Part"); p.Name = name; p.Position = Vector3.new(c * 4, 3, 10); p.Parent = m
            end
            m.Parent = workspace
            table.insert(_G.walkers, m)
        end
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([120.0, 0.0, 110.0]), 400.0));
    let first = std::time::Instant::now();
    viewer.settle(&world);
    let snapshot_ms = first.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(viewer.scene.parts.len(), 6000 + 240);
    assert_eq!(viewer.scene.characters.len(), 40);
    let mut worst = 0.0f64;
    let mut total = 0.0f64;
    for step in 1..=10 {
        run(&lua, &format!("for _, m in ipairs(_G.walkers) do for _, p in ipairs(m:GetChildren()) do if p:IsA('BasePart') then p.Position = p.Position + Vector3.new(0.5, 0, {step} * 0.1) end end end"));
        let start = std::time::Instant::now();
        let (frame, _) = viewer.pull_with(&world, 1 << 20);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        worst = worst.max(ms);
        total += ms;
        let poses = frame.records.iter().filter(|r| matches!(r, Record::PartPose { .. })).count();
        assert_eq!(poses, 240, "only the walkers moved");
    }
    eprintln!("scene stream: snapshot of 6240 parts {snapshot_ms:.1} ms; deltas of 240 moving parts avg {:.2} ms, worst {worst:.2} ms (debug build)", total / 10.0);
    assert!(worst < 250.0, "a delta pull took {worst} ms");
}

/// On a loaded machine a pull's time budget can be gone before it sends
/// anything (the refresh and the culling took it). Every pull still sends
/// some new parts and handles some changes, so the view fills in, and
/// changes left for later don't ask for a pull at once (a busy scene would
/// otherwise ask on every pull, each costing the game its budget again).
#[test]
fn a_view_fills_in_and_keeps_up_when_the_time_budget_is_gone() {
    let (lua, world) = setup();
    run(&lua, r#"
        _G.movers = {}
        for i = 1, 3000 do
            local p = Instance.new("Part"); p.Name = "S" .. i; p.Anchored = true
            p.Position = Vector3.new((i % 60) * 4, 0, math.floor(i / 60) * 4)
            p.Parent = workspace
            if i <= 1500 then table.insert(_G.movers, p) end
        end
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([120.0, 0.0, 100.0]), 2048.0));
    let none = Duration::ZERO;
    let mut pulls = 0;
    loop {
        viewer.tracker.refresh(&world, Duration::from_secs(5));
        let built = viewer.view.pull(&mut viewer.tracker, &world, viewer.ack, 1 << 20, viewer.generation, none);
        let frame = format::decode(&built.bytes).unwrap();
        let before = viewer.scene.parts.len();
        viewer.scene.apply(&frame);
        viewer.ack = built.cursor;
        pulls += 1;
        if !frame.more() {
            break;
        }
        assert!(viewer.scene.parts.len() > before, "pull {pulls} sent no new part with the budget gone");
        assert!(pulls < 40, "the view never filled in");
    }
    assert_eq!(viewer.scene.parts.len(), 3000);
    assert!(pulls >= 3000 / 256, "{pulls} pulls");
    // 1500 parts move between pulls: each pull handles at least 256 of them and
    // doesn't ask for the next pull at once; in a few pulls every pose is current.
    for step in 1..=4 {
        run(&lua, &format!("for _, p in ipairs(_G.movers) do p.Position = p.Position + Vector3.new(0, {step}, 0) end"));
        viewer.tracker.refresh(&world, Duration::from_secs(5));
        let built = viewer.view.pull(&mut viewer.tracker, &world, viewer.ack, 1 << 20, viewer.generation, none);
        let frame = format::decode(&built.bytes).unwrap();
        viewer.scene.apply(&frame);
        viewer.ack = built.cursor;
        let poses = frame.records.iter().filter(|r| matches!(r, Record::PartPose { .. })).count();
        assert!(poses >= 256, "step {step}: {poses} poses");
        assert!(!frame.more(), "step {step}: left-over changes asked for a pull at once");
    }
    for _ in 0..8 {
        viewer.tracker.refresh(&world, Duration::from_secs(5));
        let built = viewer.view.pull(&mut viewer.tracker, &world, viewer.ack, 1 << 20, viewer.generation, none);
        viewer.scene.apply(&format::decode(&built.bytes).unwrap());
        viewer.ack = built.cursor;
    }
    let lifted = viewer.scene.parts.values().filter(|p| (p.pose.position[1] - 10.0).abs() < 0.01).count();
    assert_eq!(lifted, 1500, "every mover shows its last position");
}

#[test]
fn a_viewer_that_asks_gets_the_clock_and_the_local_characters_movement() {
    let (lua, world) = setup();
    run(&lua, r#"
        local m = Instance.new("Model"); m.Name = "tester"
        local h = Instance.new("Humanoid"); h.WalkSpeed = 24; h.JumpPower = 60; h.UseJumpPower = true; h.Parent = m
        for _, part in ipairs({"HumanoidRootPart", "Head", "Torso"}) do
            local p = Instance.new("Part"); p.Name = part; p.Position = Vector3.new(0, 3, 0); p.Parent = m
        end
        m.Parent = workspace
        game.Players.LocalPlayer.Character = m
        workspace.Gravity = 100
    "#);
    // A viewer from before the clock gets neither record.
    let mut old = Viewer::new(settings(Focus::Character, 100.0));
    old.settle(&world);
    let frame = old.pull(&world);
    assert!(!frame.records.iter().any(|r| matches!(r, Record::Clock { .. } | Record::CharState { .. })));
    assert!(old.scene.clock.is_none() && old.scene.char_state.is_none());

    let mut new = Viewer::new(Settings { caps: Caps { clock: true, char_state: true, ..Caps::default() }, ..settings(Focus::Character, 100.0) });
    new.settle(&world);
    let first = new.scene.clock.expect("a clock");
    let me = new.scene.local_character().expect("the local character").id;
    let cs = new.scene.char_state.expect("the local character's movement");
    assert_eq!(cs.id, me);
    assert_eq!((cs.walk_speed, cs.jump_power, cs.gravity), (24.0, 60.0, 100.0));
    assert!(cs.flags & format::char_flags::USE_JUMP_POWER != 0);
    assert!(cs.flags & format::char_flags::AUTO_ROTATE != 0);
    assert!(cs.flags & (format::char_flags::DEAD | format::char_flags::SEATED | format::char_flags::ANCHORED) == 0);
    // Every frame starts with the clock, quiet ones too, and it only goes forward.
    std::thread::sleep(Duration::from_millis(3));
    let quiet = new.pull(&world);
    assert!(matches!(quiet.records.first(), Some(Record::Clock { .. })), "{:?}", quiet.records);
    let later = new.scene.clock.unwrap();
    assert!(later.0 > first.0 && later.1 > first.1);
    // Unchanged movement isn't sent every frame; a change is.
    assert!(!quiet.records.iter().any(|r| matches!(r, Record::CharState { .. })));
    run(&lua, "workspace.tester.Humanoid.WalkSpeed = 0; workspace.tester.HumanoidRootPart.Anchored = true");
    new.pull(&world);
    let cs = new.scene.char_state.unwrap();
    assert_eq!(cs.walk_speed, 0.0);
    assert!(cs.flags & format::char_flags::ANCHORED != 0);
}

#[test]
fn the_meshes_a_view_needs_are_those_of_the_parts_it_shows_now() {
    // The worker's "meshes loading" counted every mesh a view had ever sent,
    // so a part that left before the page asked for its mesh (a character
    // leaving, the part budget swapping far parts for near ones) left a mesh
    // "loading" forever (Brookhaven, 26 Dec 2026: 199 of them).
    let (lua, world) = setup_with(vec![
        json!({"id":"near","class_name":"MeshPart","name":"Near","parent":"ws","properties":{
            "MeshId":"rbxassetid://111","Size":{"$vector3":[2,2,2]},
            "CFrame":{"$cframe":{"position":[5,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}),
        json!({"id":"far","class_name":"MeshPart","name":"Far","parent":"ws","properties":{
            "MeshId":"rbxassetid://222","Size":{"$vector3":[2,2,2]},
            "CFrame":{"$cframe":{"position":[60,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}),
        json!({"id":"twin","class_name":"MeshPart","name":"Twin","parent":"ws","properties":{
            "MeshId":"rbxassetid://222","Size":{"$vector3":[2,2,2]},
            "CFrame":{"$cframe":{"position":[2,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}),
    ]);
    run(&lua, r#"
        -- A SpecialMesh that isn't a FileMesh draws its own shape: its MeshId is never fetched.
        local p = Instance.new("Part"); p.Name = "Ball"; p.Position = Vector3.new(0, 3, 0)
        local m = Instance.new("SpecialMesh"); m.MeshType = Enum.MeshType.Sphere; m.MeshId = "rbxassetid://333"; m.Parent = p
        p.Parent = workspace
        local h = Instance.new("Part"); h.Name = "Hat"; h.Position = Vector3.new(0, 1, 0)
        local f = Instance.new("SpecialMesh"); f.MeshType = Enum.MeshType.FileMesh; f.MeshId = "rbxassetid://444"; f.Parent = h
        h.Parent = workspace
    "#);
    let mut viewer = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    viewer.settle(&world);
    let uses = viewer.view.mesh_uses();
    let mut ids: Vec<u64> = uses.keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![111, 222, 444]);
    // 222's nearest part is the twin, 2 studs away; the priority is the squared distance
    // over the squared size (2x2x2: radius sqrt 3).
    assert!((uses[&222] - 4.0 / 3.0).abs() < 1e-3 && (uses[&111] - 25.0 / 3.0).abs() < 1e-3, "{uses:?}");
    // Parts leave: their meshes go from what the view needs.
    run(&lua, "workspace.Near:Destroy(); workspace.Twin:Destroy(); workspace.Hat.Mesh.MeshId = 'rbxassetid://555'");
    viewer.settle(&world);
    let mut ids: Vec<u64> = viewer.view.mesh_uses().keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![222, 555]);
    run(&lua, "workspace.Far.Position = Vector3.new(5000, 0, 0)");
    viewer.settle(&world);
    assert!(!viewer.view.mesh_uses().contains_key(&222), "culled: not needed");
}

#[test]
fn over_the_budget_the_parts_that_look_biggest_stay_and_come_first() {
    // 400 one-stud bolts near the focus and 100 forty-stud buildings far off, a
    // budget of 300: the buildings look bigger than the far bolts, so they all stay
    // (a count or distance cut kept the bolts and lost the town).
    let (lua, world) = setup();
    run(&lua, r#"
        for i = 1, 400 do local p = Instance.new('Part'); p.Name = 'Bolt' .. i; p.Size = Vector3.new(1, 1, 1)
            p.Position = Vector3.new(10 + (i % 20) * 2, 0, math.floor(i / 20) * 2); p.Anchored = true; p.Parent = workspace end
        for i = 1, 100 do local p = Instance.new('Part'); p.Name = 'Tower' .. i; p.Size = Vector3.new(40, 40, 40)
            p.Position = Vector3.new(250 + (i % 10) * 45, 20, math.floor(i / 10) * 45); p.Anchored = true; p.Parent = workspace end
    "#);
    let mut viewer = Viewer::new(Settings { radius: 900.0, max_parts: 300, focus: Focus::Point([0.0; 3]), include: Include::default(), caps: Caps::default() });
    let (first, _) = viewer.pull_with(&world, 4096);
    // The first frame (a few KiB) already holds towers: they come before most bolts.
    let names: Vec<String> = first.records.iter().filter_map(|r| if let Record::PartNew { name, .. } = r { Some(name.clone()) } else { None }).collect();
    assert!(names.iter().take(20).any(|n| n.starts_with("Tower")), "{names:?}");
    viewer.settle(&world);
    let (_, built) = viewer.pull_with(&world, 1 << 20);
    let towers = viewer.scene.parts.values().filter(|p| p.name.starts_with("Tower")).count();
    assert_eq!(towers, 100, "every building stays");
    assert_eq!(viewer.scene.parts.len(), 300);
    assert_eq!(built.stats.over_budget, 200);
    // The bolts kept are the nearest ones.
    assert!(viewer.scene.parts.values().any(|p| p.name == "Bolt1"));
    assert!(!viewer.scene.parts.values().any(|p| p.name == "Bolt399"));
}

#[test]
fn a_twenty_thousand_part_view_fills_in_and_its_deltas_stay_cheap() {
    // A Brookhaven-sized view (19 500 parts in view, 26 Dec 2026): it fills in within the
    // byte budget, and a pull that only moves a few characters costs little per part.
    let (lua, world) = setup();
    // In frames of 4 000 parts: the pose journal empties when a frame ends (one
    // script writing 20 000 parts in one go is past its limit).
    for chunk in 0..5 {
        run(&lua, &format!(r#"
            for i = {} + 1, {} + 4000 do
                local p = Instance.new("Part"); p.Anchored = true; p.Size = Vector3.new(2, 2, 2)
                p.Position = Vector3.new((i % 150) * 3, 0, math.floor(i / 150) * 3)
                p.Parent = workspace
            end
        "#, chunk * 4000, chunk * 4000));
        world.borrow_mut().effects.remove("mutations");
    }
    run(&lua, r#"
        _G.walkers = {}
        for c = 1, 20 do
            local m = Instance.new("Model"); m.Name = "W" .. c
            Instance.new("Humanoid", m)
            for _, name in ipairs({"HumanoidRootPart", "Head", "UpperTorso", "LowerTorso"}) do
                local p = Instance.new("Part"); p.Name = name; p.Position = Vector3.new(c * 4, 3, 10); p.Parent = m
            end
            m.Parent = workspace
            table.insert(_G.walkers, m)
        end
    "#);
    let mut viewer = Viewer::new(Settings { radius: 400.0, max_parts: 20_000, focus: Focus::Point([225.0, 0.0, 200.0]), include: Include::default(), caps: Caps::default() });
    let pulls = viewer.settle(&world);
    assert_eq!(viewer.scene.parts.len(), 20_000 + 80);
    assert!(pulls >= 2, "the snapshot came in parts of at most 1 MiB: {pulls}");
    let mut worst = 0.0f64;
    let mut phases = [0u64; 4];
    for step in 1..=5 {
        run(&lua, &format!("for _, m in ipairs(_G.walkers) do for _, p in ipairs(m:GetChildren()) do if p:IsA('BasePart') then p.Position = p.Position + Vector3.new(0.5, 0, {step} * 0.1) end end end"));
        let start = std::time::Instant::now();
        let (frame, built) = viewer.pull_with(&world, 1 << 20);
        worst = worst.max(start.elapsed().as_secs_f64() * 1000.0);
        for (k, us) in built.stats.phase_us.iter().enumerate() {
            phases[k] += *us as u64;
        }
        let poses = frame.records.iter().filter(|r| matches!(r, Record::PartPose { .. })).count();
        assert_eq!(poses, 80, "only the walkers moved");
        assert_eq!(built.stats.in_view, 20_080);
    }
    eprintln!("scene stream, 20 080 parts in view: worst delta pull {worst:.1} ms; phases (cull, left/changed, new, rest) {:?} us over 5 pulls (debug build)", phases);
    assert!(worst < 1500.0, "a delta pull took {worst} ms");
}

#[test]
fn a_viewer_that_asks_gets_the_lights_that_are_on_near_it() {
    let (lua, world) = setup();
    run(&lua, r#"
        local lamp = Instance.new("Part"); lamp.Name = "Lamp"; lamp.Anchored = true; lamp.Position = Vector3.new(0, 8, 0)
        local bulb = Instance.new("PointLight"); bulb.Name = "Bulb"; bulb.Brightness = 2; bulb.Range = 16; bulb.Color = Color3.new(1, 0.8, 0.5); bulb.Parent = lamp
        lamp.Parent = workspace
        local post = Instance.new("Part"); post.Name = "Post"; post.Anchored = true; post.Position = Vector3.new(10, 4, 0)
        local a = Instance.new("Attachment"); a.CFrame = CFrame.new(0, 2, 0); a.Parent = post
        local spot = Instance.new("SpotLight"); spot.Angle = 45; spot.Face = Enum.NormalId.Bottom; spot.Range = 20; spot.Parent = a
        post.Parent = workspace
        local sign = Instance.new("Part"); sign.Name = "Sign"; sign.Anchored = true; sign.Position = Vector3.new(-10, 4, 0)
        local surface = Instance.new("SurfaceLight"); surface.Face = Enum.NormalId.Top; surface.Parent = sign
        sign.Parent = workspace
        local ghost = Instance.new("Part"); ghost.Name = "Ghost"; ghost.Anchored = true; ghost.Transparency = 1; ghost.Position = Vector3.new(0, 3, 20)
        Instance.new("PointLight", ghost)
        ghost.Parent = workspace
        local off = Instance.new("Part"); off.Name = "Off"; off.Anchored = true; off.Position = Vector3.new(5, 1, 5)
        local dark = Instance.new("PointLight"); dark.Enabled = false; dark.Parent = off
        off.Parent = workspace
        local far = Instance.new("Part"); far.Name = "Far"; far.Anchored = true; far.Position = Vector3.new(500, 1, 0)
        Instance.new("PointLight", far)
        far.Parent = workspace
    "#);
    // A viewer from before lights gets none.
    let mut old = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    old.settle(&world);
    assert!(old.scene.lights.is_empty());

    let mut viewer = Viewer::new(Settings { caps: Caps { lights: true, ..Caps::default() }, ..settings(Focus::Point([0.0; 3]), 100.0) });
    viewer.settle(&world);
    let lights = &viewer.scene.lights;
    assert_eq!(lights.len(), 4, "the lamp, the spot, the surface light and the invisible lamp's: {lights:?}");
    let eid = |name: &str| viewer.part(name).id;
    let of = |part: u32| lights.values().find(|l| l.part == part).copied().unwrap_or_else(|| panic!("no light in {part}"));
    let bulb = of(eid("Lamp"));
    assert_eq!((bulb.kind, bulb.brightness, bulb.range, bulb.color), (LightKind::PointLight, 2.0, 16.0, [255, 204, 128]));
    assert_eq!(bulb.pose.position, [0.0; 3], "relative to its part");
    let spot = of(eid("Post"));
    assert_eq!((spot.kind, spot.angle, spot.face, spot.range), (LightKind::SpotLight, 45.0, 4, 20.0));
    assert_eq!(spot.pose.position, [0.0, 2.0, 0.0], "its Attachment's CFrame");
    let surface = of(eid("Sign"));
    assert_eq!((surface.kind, surface.face), (LightKind::SurfaceLight, 1));
    // The invisible part isn't in the stream: its light stands in the world.
    let ghost = of(0);
    assert_eq!(ghost.pose.position, [0.0, 3.0, 20.0]);

    // A change is sent again; a light turned off or destroyed goes.
    run(&lua, "workspace.Lamp.Bulb.Brightness = 5");
    std::thread::sleep(Duration::from_millis(260));
    let frame = viewer.pull(&world);
    assert!(frame.records.iter().any(|r| matches!(r, Record::Light { .. })), "{:?}", frame.records);
    assert_eq!(viewer.scene.lights.values().find(|l| l.part == viewer.part("Lamp").id).unwrap().brightness, 5.0);
    run(&lua, "workspace.Lamp.Bulb.Enabled = false; workspace.Sign.SurfaceLight:Destroy()");
    std::thread::sleep(Duration::from_millis(260));
    let frame = viewer.pull(&world);
    assert_eq!(frame.records.iter().filter(|r| matches!(r, Record::LightDel { .. })).count(), 2, "{:?}", frame.records);
    assert_eq!(viewer.scene.lights.len(), 2);
    // Nothing changed: nothing sent.
    std::thread::sleep(Duration::from_millis(260));
    let quiet = viewer.pull(&world);
    assert!(!quiet.records.iter().any(|r| matches!(r, Record::Light { .. } | Record::LightDel { .. })), "{:?}", quiet.records);
}

fn effects_settings() -> Settings {
    Settings { caps: Caps { effects: true, ..Caps::default() }, ..settings(Focus::Point([0.0; 3]), 100.0) }
}

fn effect_records(frame: &format::Frame) -> Vec<&Record> {
    frame.records.iter().filter(|r| matches!(r, Record::Emitter(_) | Record::Legacy(_) | Record::Beam(_) | Record::Trail(_) | Record::EffectDel { .. } | Record::EffectPose { .. })).collect()
}

const EFFECTS: &str = r#"
    local p = Instance.new("Part"); p.Name = "Pad"; p.Anchored = true; p.Size = Vector3.new(4, 1, 2); p.Position = Vector3.new(0, 0, 0)
    local e = Instance.new("ParticleEmitter"); e.Name = "Sparks"; e.Rate = 50; e.Lifetime = NumberRange.new(1, 2)
    e.Speed = NumberRange.new(3); e.SpreadAngle = Vector2.new(10, 20); e.LightEmission = 1
    e.Size = NumberSequence.new({NumberSequenceKeypoint.new(0, 1), NumberSequenceKeypoint.new(1, 0, 0.5)})
    e.Color = ColorSequence.new(Color3.new(1, 0, 0), Color3.new(0, 0, 1))
    e.EmissionDirection = Enum.NormalId.Front; e.Shape = Enum.ParticleEmitterShape.Sphere; e.Texture = "rbxassetid://987"
    e.Parent = p
    local a = Instance.new("Attachment"); a.Position = Vector3.new(0, 2, 0); a.Parent = p
    local f = Instance.new("Fire"); f.Size = 7; f.Heat = 12; f.Parent = a
    p.Parent = workspace
    local q = Instance.new("Part"); q.Name = "Post"; q.Anchored = true; q.Position = Vector3.new(10, 0, 0); q.Parent = workspace
    local b = Instance.new("Attachment"); b.Parent = q
    local beam = Instance.new("Beam"); beam.Attachment0 = a; beam.Attachment1 = b; beam.Width0 = 2; beam.CurveSize0 = 3; beam.FaceCamera = true; beam.Parent = p
    local t = Instance.new("Trail"); t.Attachment0 = a; t.Attachment1 = b; t.Lifetime = 3; t.Parent = q
    local ghost = Instance.new("Part"); ghost.Name = "Ghost"; ghost.Anchored = true; ghost.Transparency = 1; ghost.Position = Vector3.new(0, 5, 5); ghost.Parent = workspace
    local s = Instance.new("Smoke"); s.Opacity = 0.25; s.RiseVelocity = 4; s.Parent = ghost
    local far = Instance.new("Part"); far.Name = "Far"; far.Anchored = true; far.Position = Vector3.new(900, 0, 0); far.Parent = workspace
    Instance.new("Sparkles").Parent = far
"#;

#[test]
fn effects_come_only_to_a_viewer_that_asks_anchored_to_their_parts() {
    let (lua, world) = setup();
    run(&lua, EFFECTS);
    let mut plain = Viewer::new(settings(Focus::Point([0.0; 3]), 100.0));
    plain.settle(&world);
    assert!(plain.scene.effects.is_empty(), "a viewer without caps effects gets none");
    let mut viewer = Viewer::new(effects_settings());
    viewer.settle(&world);
    let scene = &viewer.scene;
    assert_eq!(scene.effects.len(), 5, "the far Sparkles are culled: {:?}", scene.effects.keys());
    let pad = viewer.part("Pad").id;
    let post = viewer.part("Post").id;
    let mut kinds = (None, None, None, None, None);
    for e in scene.effects.values() {
        match e {
            format::Effect::Emitter(e) => kinds.0 = Some(e.clone()),
            format::Effect::Legacy(l) if l.kind == format::LegacyKind::Fire => kinds.1 = Some(*l),
            format::Effect::Legacy(l) => kinds.2 = Some(*l),
            format::Effect::Beam(b) => kinds.3 = Some(b.clone()),
            format::Effect::Trail(t) => kinds.4 = Some(t.clone()),
        }
    }
    let e = kinds.0.expect("the emitter");
    assert_eq!((e.anchor.part, e.anchor.size), (pad, [4.0, 1.0, 2.0]));
    assert_eq!((e.rate, e.lifetime, e.speed, e.spread, e.light_emission), (50.0, [1.0, 2.0], [3.0, 3.0], [10.0, 20.0], 1.0));
    assert_eq!((e.direction, e.shape, e.texture, e.sprite), (5, 1, 987, format::sprite::ROUND));
    assert_eq!(e.size.len(), 2);
    assert_eq!((e.size[1].value, e.size[1].envelope), (0.0, 0.5));
    assert_eq!(e.color.first().map(|c| c.color), Some([255, 0, 0]));
    assert_eq!(e.color.last().map(|c| c.color), Some([0, 0, 255]));
    assert!(e.flags & format::effect_flags::ENABLED != 0 && e.flags & format::effect_flags::POINT == 0);
    let fire = kinds.1.expect("the fire, in an attachment");
    assert_eq!((fire.anchor.part, fire.anchor.offset.position, fire.size, fire.heat), (pad, [0.0, 2.0, 0.0], 7.0, 12.0));
    let smoke = kinds.2.expect("the smoke on an invisible part");
    assert_eq!(smoke.anchor.part, 0, "its part isn't streamed: the anchor is in the world");
    assert_eq!(smoke.anchor.offset.position, [0.0, 5.0, 5.0]);
    assert_eq!((smoke.opacity, smoke.heat), (0.25, 4.0));
    assert!(!scene.parts.values().any(|p| p.name == "Ghost"));
    let beam = kinds.3.expect("the beam");
    assert_eq!((beam.a0.part, beam.a1.part, beam.width, beam.curve), (pad, post, [2.0, 1.0], [3.0, 0.0]));
    assert!(beam.flags & format::effect_flags::FACE_CAMERA != 0);
    assert_eq!(beam.transparency.first().map(|k| k.value), Some(0.5), "Roblox's default");
    let trail = kinds.4.expect("the trail");
    assert_eq!((trail.a0.part, trail.a1.part, trail.lifetime), (pad, post, 3.0));
    // Nothing changed: nothing is sent again.
    let frame = viewer.pull(&world);
    assert!(effect_records(&frame).is_empty(), "{:?}", effect_records(&frame));
}

#[test]
fn effects_follow_enabled_moves_and_removals() {
    let (lua, world) = setup();
    run(&lua, EFFECTS);
    let mut viewer = Viewer::new(effects_settings());
    viewer.settle(&world);
    // Enabled is read on every pull.
    run(&lua, "workspace.Pad.Sparks.Enabled = false");
    let frame = viewer.pull(&world);
    let sent = effect_records(&frame);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let Record::Emitter(e) = sent[0] else { panic!("{sent:?}") };
    assert_eq!(e.flags & format::effect_flags::ENABLED, 0);
    // An invisible part moving moves its effect's anchor alone.
    run(&lua, "workspace.Ghost.Position = Vector3.new(3, 5, 5)");
    let frame = viewer.pull(&world);
    let sent = effect_records(&frame);
    assert!(matches!(sent.as_slice(), [Record::EffectPose { a0, .. }] if a0.position == [3.0, 5.0, 5.0]), "{sent:?}");
    // A destroyed effect leaves at once; a part leaving the view takes its effects.
    run(&lua, "workspace.Pad.Sparks:Destroy()");
    let frame = viewer.pull(&world);
    assert!(matches!(effect_records(&frame).as_slice(), [Record::EffectDel { .. }]), "{:?}", effect_records(&frame));
    // A beam's or trail's far end leaving the view keeps it (its first end is near), that end
    // anchored in the world where the attachment is.
    run(&lua, "workspace.Post.Position = Vector3.new(800, 0, 0)");
    viewer.settle(&world);
    let left: Vec<&format::Effect> = viewer.scene.effects.values().collect();
    assert_eq!(left.len(), 4, "the fire, the smoke, the beam and the trail stay: {left:?}");
    let beam = left.iter().find_map(|e| if let format::Effect::Beam(b) = e { Some(b) } else { None }).expect("the beam");
    assert_eq!((beam.a0.part, beam.a1.part, beam.a1.offset.position), (viewer.part("Pad").id, 0, [800.0, 0.0, 0.0]));
    // The part its first end hangs from leaving the view takes the effect.
    run(&lua, "workspace.Pad.Position = Vector3.new(-900, 0, 0)");
    viewer.settle(&world);
    let left: Vec<&format::Effect> = viewer.scene.effects.values().collect();
    assert_eq!(left.len(), 1, "only the smoke stays: {left:?}");
    // A restart sends them all again.
    viewer.ack = 0;
    viewer.settle(&world);
    assert_eq!(viewer.scene.effects.len(), 1);
    // A new one comes with the next listing (twice a second).
    run(&lua, "local s = Instance.new('Sparkles'); s.SparkleColor = Color3.new(0, 1, 0); s.Parent = workspace.Ghost");
    std::thread::sleep(Duration::from_millis(550));
    viewer.settle(&world);
    let sparkles = viewer.scene.effects.values().find_map(|e| match e {
        format::Effect::Legacy(l) if l.kind == format::LegacyKind::Sparkles => Some(*l),
        _ => None,
    });
    assert_eq!(sparkles.map(|s| s.color), Some([0, 255, 0]));
}

fn gui_settings() -> Settings {
    Settings { caps: Caps { guis: true, ..Caps::default() }, ..settings(Focus::Point([0.0, 0.0, 0.0]), 200.0) }
}

fn gui_named<'a>(viewer: &'a Viewer, text: &str) -> Option<&'a format::Gui> {
    viewer.scene.guis.values().find(|g| g.elements.iter().any(|e| e.text == text))
}

#[test]
fn billboard_and_surface_guis_come_with_the_parts_they_are_drawn_on() {
    use format::gui::{element_flags as ef, kind, GuiKind, ROOT};
    let (lua, world) = setup();
    run(&lua, r#"
        local stand = Instance.new("Part"); stand.Name = "Stand"; stand.Anchored = true
        stand.Size = Vector3.new(4, 1, 2); stand.Position = Vector3.new(10, 0, 0); stand.Parent = workspace
        local bb = Instance.new("BillboardGui"); bb.Size = UDim2.new(4, 0, 0, 50); bb.StudsOffset = Vector3.new(0, 3, 0)
        bb.AlwaysOnTop = true; bb.MaxDistance = 80; bb.Parent = stand
        local label = Instance.new("TextLabel"); label.Size = UDim2.new(1, 0, 1, 0); label.BackgroundTransparency = 1
        label.Text = "<b>Shop</b>"; label.RichText = true; label.TextScaled = true; label.TextColor3 = Color3.new(1, 1, 0)
        label.TextXAlignment = Enum.TextXAlignment.Left; label.Parent = bb
        local stroke = Instance.new("UIStroke"); stroke.Thickness = 2; stroke.Parent = label

        local board = Instance.new("Part"); board.Name = "Board"; board.Anchored = true
        board.Size = Vector3.new(8, 6, 1); board.Position = Vector3.new(-10, 3, 0); board.Parent = workspace
        local sg = Instance.new("SurfaceGui"); sg.Face = Enum.NormalId.Back; sg.CanvasSize = Vector2.new(400, 300); sg.Parent = board
        local frame = Instance.new("Frame"); frame.Size = UDim2.new(1, 0, 1, 0); frame.BackgroundColor3 = Color3.new(0, 0, 0)
        frame.BackgroundTransparency = 0.5; frame.Parent = sg
        Instance.new("UICorner").Parent = frame
        local list = Instance.new("UIListLayout"); list.SortOrder = Enum.SortOrder.LayoutOrder; list.Padding = UDim.new(0, 4); list.Parent = frame
        for i, name in ipairs({"second", "first"}) do
            local row = Instance.new("TextLabel"); row.Text = name; row.LayoutOrder = 3 - i; row.Size = UDim2.new(1, 0, 0, 30); row.Parent = frame
        end
        local hidden = Instance.new("TextLabel"); hidden.Text = "hidden"; hidden.Visible = false; hidden.Parent = frame
        local off = Instance.new("SurfaceGui"); off.Enabled = false; off.Parent = board
        local stray = Instance.new("TextLabel"); stray.Text = "stray"; stray.Parent = off
    "#);
    // A viewer that doesn't ask gets none.
    let mut old = Viewer::new(settings(Focus::Point([0.0, 0.0, 0.0]), 200.0));
    old.settle(&world);
    assert!(old.scene.guis.is_empty());

    let mut viewer = Viewer::new(gui_settings());
    viewer.settle(&world);
    assert_eq!(viewer.scene.guis.len(), 2, "{:?}", viewer.scene.guis);
    let stand = viewer.part("Stand").id;
    let bb = gui_named(&viewer, "Shop").expect("the billboard, its rich text shown plain");
    assert_eq!((bb.kind, bb.part), (GuiKind::Billboard, stand));
    assert_eq!(bb.size, format::UDim2::new(4.0, 0.0, 0.0, 50.0));
    assert_eq!(bb.studs_offset, [0.0, 3.0, 0.0]);
    assert_eq!(bb.max_distance, 80.0);
    assert!(bb.flags & format::gui::flags::ALWAYS_ON_TOP != 0);
    let label = &bb.elements[0];
    assert_eq!((label.kind, label.parent, label.text_color, label.background[3]), (kind::TEXT, ROOT, [255, 255, 0, 255], 0));
    assert!(label.flags & ef::TEXT_SCALED != 0);
    assert_eq!(label.align & 15, 0, "left");
    assert_eq!((label.stroke, label.stroke_size), ([0, 0, 0, 255], 2), "a UIStroke outlines the text");

    let board = viewer.part("Board").id;
    let sg = gui_named(&viewer, "first").expect("the surface GUI");
    assert_eq!((sg.kind, sg.part, sg.face, sg.canvas_size), (GuiKind::Surface, board, 2, [400.0, 300.0]));
    assert_eq!(sg.elements.len(), 3, "the frame and its two visible rows: {:?}", sg.elements);
    let frame = &sg.elements[0];
    assert_eq!((frame.background, frame.layout, frame.layout_padding), ([0, 0, 0, 128], format::gui::layout::VERTICAL, [0.0, 4.0]));
    assert!(frame.flags & ef::CORNER != 0 && frame.corner == [0.0, 8.0]);
    let index = |t: &str| sg.elements.iter().find(|e| e.text == t).map(|e| (e.parent, e.layout_index)).unwrap();
    assert_eq!(index("first"), (0, 0));
    assert_eq!(index("second"), (0, 1));
    assert!(gui_named(&viewer, "stray").is_none(), "a disabled GUI isn't sent");

    // A change shows (after the re-read interval); disabling takes it away; so does destroying the part.
    run(&lua, r#"workspace.Stand.BillboardGui.TextLabel.Text = "Closed""#);
    std::thread::sleep(Duration::from_millis(350));
    viewer.pull(&world);
    assert!(gui_named(&viewer, "Closed").is_some(), "{:?}", viewer.scene.guis);
    run(&lua, "workspace.Board.SurfaceGui.Enabled = false");
    // (The index looks the world up again once a second.)
    std::thread::sleep(Duration::from_millis(1050));
    viewer.pull(&world);
    assert!(gui_named(&viewer, "first").is_none());
    run(&lua, "workspace.Stand:Destroy()");
    viewer.settle(&world);
    assert!(viewer.scene.guis.is_empty(), "{:?}", viewer.scene.guis);
}

#[test]
fn a_gui_keeps_its_invisible_part_in_view_and_an_attachment_places_it() {
    let (lua, world) = setup();
    run(&lua, r#"
        local anchor = Instance.new("Part"); anchor.Name = "Anchor"; anchor.Transparency = 1; anchor.Anchored = true
        anchor.Position = Vector3.new(0, 5, 0); anchor.Parent = workspace
        local att = Instance.new("Attachment"); att.Position = Vector3.new(0, 2, 0); att.Parent = anchor
        local bb = Instance.new("BillboardGui"); bb.Adornee = att; bb.Size = UDim2.new(0, 100, 0, 20); bb.Parent = anchor
        local t = Instance.new("TextLabel"); t.Text = "Quest"; t.Parent = bb
        local ghost = Instance.new("Part"); ghost.Name = "Ghost"; ghost.Transparency = 1; ghost.Anchored = true; ghost.Parent = workspace
        -- Not drawn: a GUI outside the world, and one in a PlayerGui without an Adornee.
        local away = Instance.new("BillboardGui"); away.Adornee = anchor; away.Parent = game.ReplicatedStorage
        local a = Instance.new("TextLabel"); a.Text = "away"; a.Parent = away
    "#);
    let mut plain = Viewer::new(settings(Focus::Point([0.0, 0.0, 0.0]), 200.0));
    plain.settle(&world);
    assert!(plain.scene.parts.values().all(|p| p.name != "Anchor"), "an invisible part isn't sent for its own sake");
    let mut viewer = Viewer::new(gui_settings());
    viewer.settle(&world);
    let anchor = viewer.part("Anchor").id;
    let gui = gui_named(&viewer, "Quest").expect("the quest marker");
    assert_eq!((gui.part, gui.offset), (anchor, [0.0, 2.0, 0.0]));
    assert!(viewer.scene.parts.values().all(|p| p.name != "Ghost"), "an invisible part with no GUI stays out");
    assert!(gui_named(&viewer, "away").is_none());
}

#[test]
fn a_viewer_lists_guis_in_its_caps_and_the_record_survives_a_lost_reply() {
    let (lua, world) = setup();
    run(&lua, r#"
        local p = Instance.new("Part"); p.Anchored = true; p.Parent = workspace
        local bb = Instance.new("BillboardGui"); bb.Size = UDim2.new(2, 0, 1, 0); bb.Parent = p
        local t = Instance.new("TextLabel"); t.Text = "Hi"; t.Parent = bb
    "#);
    let mut viewer = Viewer::new(gui_settings());
    viewer.settle(&world);
    let shown = viewer.scene.guis.clone();
    assert_eq!(shown.len(), 1);
    // A pull whose reply is lost: the next one, acknowledging the last frame
    // the viewer applied, gets the pending frame rebuilt (nothing lost or doubled).
    run(&lua, r#"workspace.Part.BillboardGui.TextLabel.Text = "Bye""#);
    std::thread::sleep(Duration::from_millis(350));
    viewer.tracker.refresh(&world, Duration::from_secs(5));
    let lost = viewer.view.pull(&mut viewer.tracker, &world, viewer.ack, 1 << 20, viewer.generation, Duration::from_secs(5));
    assert!(format::decode(&lost.bytes).unwrap().records.iter().any(|r| matches!(r, Record::Gui(_))));
    viewer.pull(&world);
    assert!(gui_named(&viewer, "Bye").is_some(), "{:?}", viewer.scene.guis);
    assert_eq!(viewer.scene.guis.len(), 1);
}

#[test]
fn what_characters_wear_goes_to_a_viewer_that_asks() {
    let pose = |x: f32| json!({"$cframe":{"position":[x,3,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let (lua, world) = setup_with(vec![
        json!({"id":"me","class_name":"Model","name":"tester","parent":"ws","properties":{}}),
        json!({"id":"me_h","class_name":"Humanoid","name":"Humanoid","parent":"me","properties":{}}),
        json!({"id":"me_root","class_name":"Part","name":"HumanoidRootPart","parent":"me","properties":{"CFrame":pose(0.0)}}),
        json!({"id":"me_torso","class_name":"Part","name":"Torso","parent":"me","properties":{"CFrame":pose(0.0)}}),
        json!({"id":"me_head","class_name":"Part","name":"Head","parent":"me","properties":{"CFrame":pose(0.0)}}),
        json!({"id":"me_face","class_name":"Decal","name":"face","parent":"me_head","properties":{
            "Texture":"rbxasset://textures/face.png","Face":{"$enum":{"value":5}}}}),
        json!({"id":"me_shirt","class_name":"Shirt","name":"Shirt","parent":"me","properties":{
            "ShirtTemplate":"http://www.roblox.com/asset/?id=101","Color3":{"$color3":[1,0.5,0]}}}),
        json!({"id":"me_pants","class_name":"Pants","name":"Pants","parent":"me","properties":{"PantsTemplate":"rbxassetid://102"}}),
        json!({"id":"me_tee","class_name":"ShirtGraphic","name":"Shirt Graphic","parent":"me","properties":{"Graphic":"rbxassetid://103"}}),
        // A second character: only a face (a decal on its head's back is not one).
        json!({"id":"bob","class_name":"Model","name":"Bob","parent":"ws","properties":{}}),
        json!({"id":"bob_h","class_name":"Humanoid","name":"Humanoid","parent":"bob","properties":{}}),
        json!({"id":"bob_root","class_name":"Part","name":"HumanoidRootPart","parent":"bob","properties":{"CFrame":pose(10.0)}}),
        json!({"id":"bob_head","class_name":"Part","name":"Head","parent":"bob","properties":{"CFrame":pose(10.0)}}),
        json!({"id":"bob_sticker","class_name":"Decal","name":"Sticker","parent":"bob_head","properties":{
            "Texture":"rbxassetid://299","Face":{"$enum":{"value":2}}}}),
        json!({"id":"bob_face","class_name":"Decal","name":"face","parent":"bob_head","properties":{
            "Texture":"rbxassetid://204","Transparency":0.5}}),
        // A MeshPart with a SurfaceAppearance in its Transparency alpha mode.
        json!({"id":"hair","class_name":"MeshPart","name":"Hair","parent":"ws","properties":{
            "MeshId":"rbxassetid://500","TextureID":"rbxassetid://501","Size":{"$vector3":[1,1,1]},"CFrame":pose(20.0)}}),
        json!({"id":"hair_sa","class_name":"SurfaceAppearance","name":"SurfaceAppearance","parent":"hair","properties":{
            "ColorMap":"rbxassetid://502","AlphaMode":{"$enum":{"value":1}}}}),
    ]);
    run(&lua, "game.Players.LocalPlayer.Character = workspace.tester");
    // A viewer from before: no looks, the stream as it was.
    let mut old = Viewer::new(settings(Focus::Point([0.0; 3]), 200.0));
    old.settle(&world);
    assert!(old.scene.looks.is_empty());
    assert_eq!(old.scene.characters.len(), 2);

    let mut viewer = Viewer::new(Settings { caps: Caps { char_look: true, images: true, ..Caps::default() }, ..settings(Focus::Point([0.0; 3]), 200.0) });
    viewer.settle(&world);
    let me = viewer.scene.local_character().expect("the local character").id;
    let look = viewer.scene.looks.get(&me).copied().expect("what the local character wears");
    assert_eq!((look.shirt, look.pants, look.graphic), (101, 102, 103));
    assert_eq!(look.shirt_color, [255, 128, 0]);
    assert_eq!(look.face, 0, "the default face is an engine file, not an asset");
    let bob = viewer.scene.characters.values().find(|c| c.name == "Bob").unwrap().id;
    let bob_look = viewer.scene.looks[&bob];
    assert_eq!((bob_look.face, bob_look.face_transparency, bob_look.shirt), (204, 128, 0));
    // The hair's colour map replaces its TextureID, and cuts out.
    let hair = viewer.part("Hair").mesh.unwrap();
    assert_eq!(hair.texture, 502);
    assert_eq!(hair.mesh_type, format::mesh_part::SURFACE_APPEARANCE | format::mesh_part::ALPHA_CUTOUT);
    // What the viewer needs, and what `scene.asset` may fetch.
    let uses = viewer.view.image_uses();
    let mut ids: Vec<u64> = uses.keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![101, 102, 103, 204, 502]);
    assert!(uses[&101] < uses[&502], "the local character's clothes are nearer than the hair");
    for id in [101, 102, 103, 204, 502] {
        assert!(viewer.view.images.contains(&id), "{id}");
    }
    // Unchanged: not sent again.
    let quiet = viewer.pull(&world);
    assert!(!quiet.records.iter().any(|r| matches!(r, Record::CharLook(_))));
    // A character that takes its shirt off: an updated look (characters are read every 2 s).
    run(&lua, "workspace.tester.Shirt:Destroy()");
    std::thread::sleep(Duration::from_millis(2100));
    viewer.settle(&world);
    assert_eq!(viewer.scene.looks[&me].shirt, 0);
    assert_eq!(viewer.scene.looks[&me].pants, 102);
    // One that leaves takes its look with it.
    run(&lua, "workspace.Bob:Destroy()");
    viewer.settle(&world);
    assert!(!viewer.scene.looks.contains_key(&bob));
    // A view that starts over sends the looks again.
    viewer.ack = 999;
    viewer.settle(&world);
    let me = viewer.scene.local_character().expect("the local character again").id;
    assert_eq!(viewer.scene.looks[&me].pants, 102);
}
