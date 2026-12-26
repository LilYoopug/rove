//! Live input (live_ops/input.rs, input_screen.rs) on a fixture VM: coordinate
//! clicks reach GUI buttons in the real 0.751 client's order (see
//! input_screen.rs), keys reach UserInputService and ContextActionService,
//! held input lets go when its page goes quiet, and the executor's mouse
//! functions click buttons too.
use crate::live_ops::LiveOps;
use crate::runtime_owner::Runtime;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn snapshot() -> Value {
    let mut s: Value =
        serde_json::from_str(include_str!("../../../tools/fixtures/rust-rewrite/compact/snapshot.json")).unwrap();
    s["nodes"].as_array_mut().unwrap().push(json!({
        "id": "scope:player-gui", "class_name": "PlayerGui", "name": "PlayerGui",
        "parent": "scope:player-1", "properties": {}
    }));
    s
}

struct Rig {
    vm: Runtime,
    live: Arc<LiveOps>,
    lines: Arc<Mutex<Vec<Value>>>,
    next: u64,
}

impl Rig {
    fn new() -> Self {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let out = lines.clone();
        let live = LiveOps::new(Box::new(move |line| out.lock().unwrap().push(serde_json::from_slice(line).unwrap())));
        let mut vm = Runtime::new(snapshot(), 64).unwrap();
        vm.poll().unwrap();
        Self { vm, live, lines, next: 0 }
    }

    fn lua(&mut self, source: &str) -> Value {
        self.vm.execute_control(source.into(), 200).unwrap()
    }

    fn text(&mut self, source: &str) -> String {
        let reply = self.lua(source);
        reply["values"][0].as_str().unwrap_or_default().to_owned()
    }

    /// One live request, answered on this "owner thread", then a frame.
    fn ask(&mut self, action: &str, args: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.live.submit(json!({"op": "live", "id": id, "action": action, "args": args}), || true);
        self.live.poll(&mut self.vm, true);
        self.vm.poll().unwrap();
        let lines = self.lines.lock().unwrap();
        let reply = lines.iter().find(|l| l["kind"] == "live_reply" && l["id"] == id).cloned().expect("a reply");
        if reply["ok"] == true {
            Ok(reply["data"].clone())
        } else {
            Err(reply["error"].as_str().unwrap_or_default().to_owned())
        }
    }

    /// Let timers (key and button releases) run.
    fn settle(&mut self, ms: u64) {
        let until = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            self.live.poll(&mut self.vm, true);
            self.vm.poll().unwrap();
        }
    }

    fn events(&self, name: &str) -> Vec<Value> {
        let lines = self.lines.lock().unwrap();
        lines.iter().filter(|l| l["kind"] == "live_event" && l["event"] == name).map(|l| l["data"].clone()).collect()
    }
}

const RECORDER: &str = r#"
    local order = {}
    _G.order = order
    local function add(s) table.insert(order, s) end
    local p = game:GetService("Players").LocalPlayer
    local pg = p:FindFirstChildOfClass("PlayerGui")
    local sg = Instance.new("ScreenGui")
    sg.Name = "Probe"
    sg.Parent = pg
    local b = Instance.new("TextButton")
    b.Name = "ProbeButton"
    b.Size = UDim2.fromOffset(200, 100)
    b.Position = UDim2.fromOffset(300, 200)
    b.Parent = sg
    local f = Instance.new("Frame")
    f.Name = "Passive"
    f.Size = UDim2.fromOffset(150, 80)
    f.Position = UDim2.fromOffset(600, 200)
    f.Parent = sg
    local uis = game:GetService("UserInputService")
    local function button(i) return i.UserInputType == Enum.UserInputType.MouseButton1 end
    b.MouseButton1Down:Connect(function(x, y) add("Down " .. x .. "," .. y) end)
    b.MouseButton1Up:Connect(function(x, y) add("Up " .. x .. "," .. y) end)
    b.MouseButton1Click:Connect(function() add("Click") end)
    b.Activated:Connect(function(i, n) add("Activated " .. i.UserInputType.Name .. " " .. tostring(n)) end)
    b.InputBegan:Connect(function(i) if button(i) then add("InputBegan " .. tostring(i.Position)) end end)
    b.InputEnded:Connect(function(i) if button(i) then add("InputEnded") end end)
    f.InputBegan:Connect(function(i) if button(i) then add("Passive.InputBegan") end end)
    uis.InputBegan:Connect(function(i, g) if button(i) then add("UIS.InputBegan " .. tostring(g)) end end)
    uis.InputEnded:Connect(function(i, g) if button(i) then add("UIS.InputEnded " .. tostring(g)) end end)
    local m = p:GetMouse()
    m.Button1Down:Connect(function() add("Mouse.Button1Down") end)
    m.Button1Up:Connect(function() add("Mouse.Button1Up") end)
"#;

fn order(rig: &mut Rig) -> String {
    let order = rig.text("local s = table.concat(_G.order, '|') table.clear(_G.order) return s");
    order
}

#[test]
fn a_click_at_a_text_buttons_centre_fires_its_events_in_the_real_clients_order() {
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    // GuiObject space; the default display's topbar is 58 px (window y = 308).
    let reply = rig.ask("input.click", json!({"x": 400, "y": 250})).unwrap();
    assert_eq!(reply["target"]["kind"], "gui");
    assert_eq!(reply["target"]["name"], "ProbeButton");
    rig.settle(150);
    assert_eq!(
        order(&mut rig),
        "Down 400,308|InputBegan 400, 250, 0|UIS.InputBegan true|Click|Up 400,308|Activated MouseButton1 0|InputEnded|UIS.InputEnded true"
    );
    // Off the GUI: PlayerMouse first, then UserInputService, not processed.
    rig.ask("input.click", json!({"x": 900, "y": 700})).unwrap();
    rig.settle(150);
    assert_eq!(order(&mut rig), "Mouse.Button1Down|UIS.InputBegan false|Mouse.Button1Up|UIS.InputEnded false");
    // A Frame with Active false sees the press and lets it through.
    rig.ask("input.click", json!({"x": 675, "y": 240})).unwrap();
    rig.settle(150);
    assert_eq!(order(&mut rig), "Passive.InputBegan|Mouse.Button1Down|UIS.InputBegan false|Mouse.Button1Up|UIS.InputEnded false");
}

#[test]
fn a_press_dragged_off_the_button_ends_it_without_a_click() {
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    let driver = "page_driver_0123456789abcdefghijklmnop";
    let attached = rig.ask("input.attach", json!({"client": driver})).unwrap();
    let lease = attached["lease"].as_str().unwrap().to_owned();
    assert_eq!(attached["ttl_ms"], 2000);
    let mouse = |kind: &str, phase: &str, x: f64, y: f64| {
        json!({"input_type": kind, "phase": phase, "position": [x, y, 0], "delta": [0, 0, 0], "mouse_location": [x, y]})
    };
    rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 1, "events": [
        mouse("MouseMovement", "change", 400., 250.), mouse("MouseButton1", "begin", 400., 250.)
    ]})).unwrap();
    rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [
        mouse("MouseMovement", "change", 400., 450.), mouse("MouseButton1", "end", 400., 450.)
    ]})).unwrap();
    assert_eq!(
        order(&mut rig),
        "Down 400,308|InputBegan 400, 250, 0|UIS.InputBegan true|InputEnded|Mouse.Button1Up|UIS.InputEnded false"
    );
    // A repeated sequence with the same content is answered again; changed, refused.
    rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [
        mouse("MouseMovement", "change", 400., 450.), mouse("MouseButton1", "end", 400., 450.)
    ]})).unwrap();
    let reused = rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [
        mouse("MouseMovement", "change", 10., 10.)
    ]}));
    assert!(reused.unwrap_err().contains("reused"));
    // Another page can't drive or click while this one holds the lease.
    let other = "other_page_driver_0123456789abcdefghij";
    assert_eq!(rig.ask("input.attach", json!({"client": other})).unwrap_err(), "Another page controls this client");
    assert_eq!(rig.ask("input.jump", json!({})).unwrap_err(), "Another page controls this client");
    // ...unless it takes control.
    assert!(rig.ask("input.attach", json!({"client": other, "steal": true})).is_ok());
    assert!(rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 3, "events": [
        mouse("MouseMovement", "change", 5., 5.)
    ]})).unwrap_err().contains("ended"));
}

#[test]
fn keys_reach_user_input_service_and_bound_actions_and_let_go_when_the_page_goes_quiet() {
    let mut rig = Rig::new();
    rig.lua(r#"
        _G.order = {}
        local uis = game:GetService("UserInputService")
        uis.InputBegan:Connect(function(i, g)
            if i.KeyCode == Enum.KeyCode.W then table.insert(_G.order, "UIS.InputBegan " .. tostring(g)) end
        end)
        uis.InputEnded:Connect(function(i, g)
            if i.KeyCode == Enum.KeyCode.W then table.insert(_G.order, "UIS.InputEnded " .. i.UserInputState.Name) end
        end)
        game:GetService("ContextActionService"):BindAction("rove_test_forward", function(_, state)
            table.insert(_G.order, "CAS " .. state.Name)
            return Enum.ContextActionResult.Pass
        end, false, Enum.KeyCode.W)
    "#);
    let driver = "page_driver_keys_0123456789abcdefghij";
    let lease = rig.ask("input.attach", json!({"client": driver})).unwrap()["lease"].as_str().unwrap().to_owned();
    rig.ask("input.key", json!({"client": driver, "lease": lease, "sequence": 1, "key": "W", "down": true})).unwrap();
    rig.settle(50);
    assert_eq!(rig.text("return tostring(game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W))"), "true");
    // The page goes quiet: after 2 s the client lets go by itself.
    rig.settle(2300);
    assert_eq!(rig.text("return tostring(game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W))"), "false");
    let order = order(&mut rig);
    assert!(order.starts_with("UIS.InputBegan false|CAS Begin"), "{order}");
    assert!(order.contains("UIS.InputEnded Cancel"), "{order}");
    let released = rig.events("input");
    assert_eq!(released.len(), 1);
    assert_eq!(released[0]["released"], true);
    // A heartbeat brings the lease back; `move` holds the stick's keys.
    rig.ask("input.heartbeat", json!({"client": driver, "lease": lease, "sequence": 2})).unwrap();
    let moved = rig.ask("input.move", json!({"client": driver, "lease": lease, "sequence": 3, "direction": [0.7, -0.7]}));
    assert_eq!(moved.unwrap()["keys"], json!(["W", "D"]));
    let moved = rig.ask("input.move", json!({"client": driver, "lease": lease, "sequence": 4, "direction": null}));
    assert_eq!(moved.unwrap()["keys"], json!([]));
    assert_eq!(rig.text("return tostring(#game:GetService('UserInputService'):GetKeysPressed())"), "0");
}

#[test]
fn the_executors_mouse1click_over_a_button_clicks_it() {
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    // Window coordinates, like a real executor's (the button is at 300,200
    // in GuiObject space, under the 58 px topbar).
    rig.lua("mousemoveabs(400, 308) mouse1click()");
    rig.vm.poll().unwrap();
    let order = order(&mut rig);
    assert!(order.contains("Down 400,308|InputBegan 400, 250, 0|UIS.InputBegan true|Click|Up 400,308|Activated MouseButton1 0"), "{order}");
    assert!(!order.contains("Mouse.Button1Down"), "{order}");
}

#[test]
fn live_input_reports_what_it_can_do_and_refuses_bad_requests_plainly() {
    let mut rig = Rig::new();
    assert_eq!(rig.ask("input.click", json!({"x": "a"})).unwrap_err(), "A point needs x and y in the client's screen pixels");
    assert!(rig.ask("input.turn", json!({})).is_err());
    assert!(rig.ask("input.attach", json!({"client": "short"})).is_err());
    assert_eq!(rig.ask("input.text", json!({"text": "hi"})).unwrap_err(), "No text box has focus; click one first");
    let status = {
        rig.live.submit(json!({"op": "live", "id": 999, "action": "live.status"}), || true);
        let lines = rig.lines.lock().unwrap();
        lines.iter().find(|l| l["id"] == 999).unwrap()["data"].clone()
    };
    assert_eq!(status["input"], true);
    assert_eq!(status["world"], true);
}
