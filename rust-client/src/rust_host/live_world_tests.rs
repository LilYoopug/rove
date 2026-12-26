//! The world view (live_ops/world.rs, live_world.rs) on a fixture VM: frame
//! and map shapes, the yaw convention, rounding, the roster events and the
//! subscription stream.
use crate::live_ops::LiveOps;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn rig() -> (Runtime, Arc<LiveOps>, Arc<Mutex<Vec<Value>>>) {
    let snapshot: Value =
        serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
    let mut vm = Runtime::new(snapshot, 64).unwrap();
    vm.poll().unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let out = lines.clone();
    let live = LiveOps::new(Box::new(move |line| out.lock().unwrap().push(serde_json::from_slice(line).unwrap())));
    (vm, live, lines)
}

fn ask(vm: &mut Runtime, live: &LiveOps, lines: &Mutex<Vec<Value>>, id: u64, action: &str, args: Value) -> Value {
    live.submit(json!({"op": "live", "id": id, "action": action, "args": args}), || true);
    live.poll(vm, true);
    let lines = lines.lock().unwrap();
    let reply = lines.iter().find(|l| l["kind"] == "live_reply" && l["id"] == id).cloned().expect("a reply");
    assert_eq!(reply["ok"], true, "{reply}");
    reply["data"].clone()
}

#[test]
fn a_snapshot_lists_you_and_every_player_in_the_minimaps_conventions() {
    let (mut vm, live, lines) = rig();
    let frame = ask(&mut vm, &live, &lines, 1, "world.snapshot", json!({}));
    assert_eq!(frame["v"], 1);
    assert_eq!(frame["seq"], 1);
    assert_eq!(frame["me"]["name"], "FixturePlayer");
    assert_eq!(frame["me"]["user_id"], 123);
    assert_eq!(frame["me"]["pos"], json!([1.0, 2.0, 3.0]));
    // Identity rotation faces -Z: up on the map, yaw 0.
    assert_eq!(frame["me"]["yaw"], 0.0);
    assert_eq!(frame["me"]["health"], 100.0);
    assert!(frame["me"].get("dist").is_none());
    assert_eq!(frame["players"].as_array().unwrap().len(), 1);
    assert_eq!(frame["players"][0]["dist"], 0.0);
    assert_eq!(frame["streaming"], false);
    assert!(frame["me"]["walking"].is_null());
    // Facing +X reads 90 (clockwise from up), rounded to a degree; positions to 0.1 stud.
    vm.execute_control(
        "workspace.FixtureCharacter.HumanoidRootPart.CFrame = CFrame.new(1.234, 2, 3.06) * CFrame.Angles(0, -math.pi / 2 + 0.004, 0)".into(),
        100,
    )
    .unwrap();
    let frame = ask(&mut vm, &live, &lines, 2, "world.snapshot", json!({}));
    assert_eq!(frame["seq"], 2);
    assert_eq!(frame["me"]["yaw"], 90.0);
    assert_eq!(frame["me"]["pos"], json!([1.2, 2.0, 3.1]));
}

#[test]
fn a_map_draws_the_parts_around_you_lowest_first_without_characters() {
    let (mut vm, live, lines) = rig();
    vm.execute_control(r#"
        local floor = Instance.new("Part")
        floor.Name = "Floor"
        floor.Anchored = true
        floor.Size = Vector3.new(10, 1, 20)
        floor.CFrame = CFrame.new(5, 0, -10) * CFrame.Angles(0, math.rad(30), 0)
        floor.Color = Color3.fromRGB(255, 0, 0)
        floor.Parent = workspace
        local spawn = Instance.new("SpawnLocation")
        spawn.Anchored = true
        spawn.Size = Vector3.new(6, 1, 6)
        spawn.Position = Vector3.new(-20, 4, 0)
        spawn.Parent = workspace
        local roof = Instance.new("Part")
        roof.Anchored = true
        roof.Size = Vector3.new(8, 1, 8)
        roof.Position = Vector3.new(0, 30, 0)
        roof.Transparency = 0.6
        roof.CanCollide = false
        roof.Parent = workspace
    "#.into(), 100).unwrap();
    let map = ask(&mut vm, &live, &lines, 1, "world.map", json!({"radius": 2000}));
    assert_eq!(map["v"], 1);
    assert_eq!(map["center"], json!([1.0, 3.0]));
    let parts = map["parts"].as_array().unwrap();
    assert!(!parts.is_empty(), "{map}");
    assert_eq!(parts.len() as u64, map["count"].as_u64().unwrap());
    let mut top = f64::MIN;
    for part in parts {
        let row = part.as_array().unwrap();
        assert_eq!(row.len(), 8);
        let this_top = row[5].as_f64().unwrap();
        assert!(this_top >= top, "sorted by top");
        top = this_top;
        // Quantized to half a stud.
        for v in &row[0..4] {
            let v = v.as_f64().unwrap();
            assert_eq!(v * 2., (v * 2.).round());
        }
    }
    // The 1 x 1 fixture parts are too small to draw; these three are drawn.
    assert_eq!(parts.len(), 3, "{map}");
    // Rotated 30 degrees about Y (counterclockwise seen from above): 330 clockwise.
    let floor = parts.iter().find(|p| p[2] == 10.0).unwrap();
    assert_eq!(floor.as_array().unwrap()[..7], json!([5.0, -10.0, 10.0, 20.0, 330.0, 0.5, 0xff0000]).as_array().unwrap()[..]);
    assert_eq!(floor[7], 0);
    let spawn = parts.iter().find(|p| p[7].as_u64().unwrap() & 4 != 0).unwrap();
    assert_eq!(spawn[0], -20.0);
    assert_eq!(map["spawns"], json!([[-20.0, 4.0, 0.0]]));
    // See-through and not solid; the highest top is drawn last.
    assert_eq!(parts[2][7], 3);
    assert_eq!(parts[2][5], 30.5);
    // Bad arguments are refused plainly.
    live.submit(json!({"op": "live", "id": 9, "action": "world.map", "args": {"radius": 5}}), || true);
    live.poll(&mut vm, true);
    let reply = lines.lock().unwrap().iter().find(|l| l["id"] == 9).cloned().unwrap();
    assert_eq!(reply["error"], "radius is 50 to 2000 studs");
}

#[test]
fn the_roster_is_pushed_once_then_on_changes_and_subscriptions_stream_frames() {
    let (mut vm, live, lines) = rig();
    live.poll(&mut vm, true);
    let roster: Vec<Value> = lines.lock().unwrap().iter().filter(|l| l["event"] == "roster").cloned().collect();
    assert_eq!(roster.len(), 1);
    assert_eq!(roster[0]["data"]["initial"], true);
    assert_eq!(roster[0]["data"]["count"], 1);
    assert_eq!(roster[0]["data"]["players"][0]["name"], "FixturePlayer");
    // A player joins.
    vm.with_host_world(|lua, world| {
        let player = super::world::create_instance(lua, world, "Player", None).map_err(|e| e.to_string())?;
        let id = super::world::instance_id(&player).unwrap();
        super::world::set_property(lua, world, &id, "Name", json!("Visitor")).map_err(|e| e.to_string())?;
        super::world::set_property(lua, world, &id, "UserId", json!(456)).map_err(|e| e.to_string())?;
        super::world::set_property(lua, world, &id, "Parent", json!({"$ref": "scope:players"})).map_err(|e| e.to_string())?;
        Ok(())
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(260));
    live.poll(&mut vm, true);
    let roster: Vec<Value> = lines.lock().unwrap().iter().filter(|l| l["event"] == "roster").cloned().collect();
    assert_eq!(roster.len(), 2, "{roster:?}");
    assert_eq!(roster[1]["data"]["joined"][0]["name"], "Visitor");
    assert_eq!(roster[1]["data"]["count"], 2);
    // Four frames a second while subscribed, then nothing after it lapses.
    let sub = ask(&mut vm, &live, &lines, 1, "world.subscribe", json!({"hz": 4, "seconds": 1}));
    assert!(sub["until_ms"].as_u64().is_some());
    let until = Instant::now() + Duration::from_millis(1400);
    while Instant::now() < until {
        live.poll(&mut vm, true);
        std::thread::sleep(Duration::from_millis(20));
    }
    let frames = lines.lock().unwrap().iter().filter(|l| l["event"] == "world").count();
    assert!((4..=5).contains(&frames), "{frames} frames");
    let stop = ask(&mut vm, &live, &lines, 2, "world.subscribe", json!({"hz": 0}));
    assert!(stop["until_ms"].is_null());
}
