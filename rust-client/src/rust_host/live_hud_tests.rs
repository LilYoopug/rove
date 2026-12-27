//! The 3D view's play-mode HUD (live_ops/hud.rs, live_hud.rs) on a fixture
//! VM: the hotbar's slots as the ToolButton keys equip them, what the
//! character holds, the CoreGui switches and the chat bubble setting.
use crate::live_ops::LiveOps;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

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

fn reply(vm: &mut Runtime, live: &LiveOps, lines: &Mutex<Vec<Value>>, id: u64, action: &str) -> Value {
    live.submit(json!({"op": "live", "id": id, "action": action, "args": {}}), || true);
    live.poll(vm, true);
    let lines = lines.lock().unwrap();
    lines.iter().find(|l| l["kind"] == "live_reply" && l["id"] == id).cloned().expect("a reply")
}

fn hud(vm: &mut Runtime, live: &LiveOps, lines: &Mutex<Vec<Value>>, id: u64) -> Value {
    let r = reply(vm, live, lines, id, "hud.state");
    assert_eq!(r["ok"], true, "{r}");
    r["data"].clone()
}

const TOOLS: &str = r#"
    local player = game:GetService("Players").LocalPlayer
    local backpack = player:FindFirstChildOfClass("Backpack")
    if not backpack then
        backpack = Instance.new("Backpack")
        backpack.Parent = player
    end
    for i, name in ipairs({"Sword", "Rocket", "Flashlight"}) do
        local tool = Instance.new("Tool")
        tool.Name = name
        tool.RequiresHandle = false
        tool.ToolTip = name .. " tip"
        if i == 2 then tool.TextureId = "rbxassetid://1234" end
        tool.Parent = backpack
    end
"#;

#[test]
fn the_hotbar_lists_the_backpacks_tools_in_slot_order() {
    let (mut vm, live, lines) = rig();
    let empty = hud(&mut vm, &live, &lines, 1);
    assert_eq!(empty["slots"], json!([]));
    assert_eq!(empty["equipped"], Value::Null);
    assert_eq!(empty["backpack_enabled"], true);
    assert_eq!(empty["chat_enabled"], true);
    vm.execute_control(TOOLS.into(), 100).unwrap();
    let state = hud(&mut vm, &live, &lines, 2);
    let slots = state["slots"].as_array().unwrap();
    let names: Vec<&str> = slots.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Sword", "Rocket", "Flashlight"]);
    let indexes: Vec<u64> = slots.iter().map(|s| s["index"].as_u64().unwrap()).collect();
    assert_eq!(indexes, [1, 2, 3]);
    assert_eq!(slots[1]["icon"], "rbxassetid://1234");
    assert_eq!(slots[0]["icon"], "");
    assert_eq!(slots[0]["tip"], "Sword tip");
    assert!(slots.iter().all(|s| s["equipped"] == false));
    assert_eq!(state["more"], 0);
}

#[test]
fn an_equipped_tool_keeps_its_slot_and_a_tool_that_left_frees_it() {
    let (mut vm, live, lines) = rig();
    vm.execute_control(TOOLS.into(), 100).unwrap();
    let first = hud(&mut vm, &live, &lines, 1);
    vm.execute_control(
        r#"
        local player = game:GetService("Players").LocalPlayer
        local character = player.Character or workspace:FindFirstChild("FixtureCharacter")
        local humanoid = character:FindFirstChildOfClass("Humanoid")
        humanoid:EquipTool(player.Backpack.Rocket)
        "#
        .into(),
        100,
    )
    .unwrap();
    let held = hud(&mut vm, &live, &lines, 2);
    let rocket = &held["slots"][1];
    assert_eq!(rocket["name"], "Rocket");
    assert_eq!(rocket["equipped"], true, "{held}");
    assert_eq!(held["equipped"], rocket["id"]);
    assert_eq!(held["slots"][0]["equipped"], false);
    assert_eq!(rocket["id"], first["slots"][1]["id"]);
    // The sword leaves: slot 1 empties, the others keep their keys.
    vm.execute_control("game:GetService('Players').LocalPlayer.Backpack.Sword:Destroy()".into(), 100).unwrap();
    let after = hud(&mut vm, &live, &lines, 3);
    let indexes: Vec<u64> = after["slots"].as_array().unwrap().iter().map(|s| s["index"].as_u64().unwrap()).collect();
    assert_eq!(indexes, [2, 3]);
    // A new tool takes the free slot.
    vm.execute_control(
        r#"
        local tool = Instance.new("Tool")
        tool.Name = "Apple"
        tool.Parent = game:GetService("Players").LocalPlayer.Backpack
        "#
        .into(),
        100,
    )
    .unwrap();
    let refilled = hud(&mut vm, &live, &lines, 4);
    assert_eq!(refilled["slots"][0]["name"], "Apple");
    assert_eq!(refilled["slots"][0]["index"], 1);
}

#[test]
fn the_coregui_switches_and_bubble_chat_follow_the_game() {
    let (mut vm, live, lines) = rig();
    let before = hud(&mut vm, &live, &lines, 1);
    assert_eq!(before["bubble_chat"], true);
    assert_eq!(before["chat_version"], "TextChatService");
    vm.execute_control(
        r#"
        local sg = game:GetService("StarterGui")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Backpack, false)
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
        "#
        .into(),
        100,
    )
    .unwrap();
    let off = hud(&mut vm, &live, &lines, 2);
    assert_eq!(off["backpack_enabled"], false);
    assert_eq!(off["chat_enabled"], false);
    vm.execute_control("game:GetService('StarterGui'):SetCoreGuiEnabled(Enum.CoreGuiType.All, true)".into(), 100).unwrap();
    let on = hud(&mut vm, &live, &lines, 3);
    assert_eq!(on["backpack_enabled"], true);
    assert_eq!(on["chat_enabled"], true);
}

#[test]
fn live_status_says_the_worker_has_a_hud_and_unknown_verbs_are_refused() {
    let (mut vm, live, lines) = rig();
    let status = reply(&mut vm, &live, &lines, 1, "live.status");
    assert_eq!(status["data"]["hud"], true);
    let unknown = reply(&mut vm, &live, &lines, 2, "hud.nothing");
    assert_eq!(unknown["ok"], false);
}
