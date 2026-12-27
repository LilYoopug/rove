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
    s["nodes"].as_array_mut().unwrap().push(json!({
        "id": "scope:vim", "class_name": "VirtualInputManager", "name": "VirtualInputManager",
        "parent": "game", "properties": {}, "server_owned": true
    }));
    s["services"]["VirtualInputManager"] = json!("scope:vim");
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

    /// One live request answered with no frame after it: a busy client
    /// whose next frame hasn't started.
    fn ask_between_frames(&mut self, action: &str, args: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.live.submit(json!({"op": "live", "id": id, "action": action, "args": args}), || true);
        self.live.poll(&mut self.vm, true);
        let lines = self.lines.lock().unwrap();
        let reply = lines.iter().find(|l| l["kind"] == "live_reply" && l["id"] == id).cloned().expect("a reply");
        if reply["ok"] == true {
            Ok(reply["data"].clone())
        } else {
            Err(reply["error"].as_str().unwrap_or_default().to_owned())
        }
    }

    /// Live work only (timers, held keys) for `ms`, no frame: a client
    /// whose frame takes that long.
    fn without_frames(&mut self, ms: u64) {
        let until = std::time::Instant::now() + Duration::from_millis(ms);
        loop {
            self.live.poll(&mut self.vm, true);
            if std::time::Instant::now() >= until {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// One frame, then the live work that follows it.
    fn frame(&mut self) {
        self.vm.poll().unwrap();
        self.live.poll(&mut self.vm, true);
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
    assert_eq!(attached["ttl_ms"], 3000);
    let mouse = |kind: &str, phase: &str, x: f64, y: f64| {
        json!({"input_type": kind, "phase": phase, "position": [x, y, 0], "delta": [0, 0, 0], "mouse_location": [x, y]})
    };
    rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 1, "events": [
        mouse("MouseMovement", "change", 400., 250.), mouse("MouseButton1", "begin", 400., 250.)
    ]})).unwrap();
    rig.ask("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [
        mouse("MouseMovement", "change", 400., 450.), mouse("MouseButton1", "end", 400., 450.)
    ]})).unwrap();
    // The button goes up once two frames have seen it down.
    rig.settle(50);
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
    // The page goes quiet: after 3 s the client lets go by itself.
    rig.settle(2000);
    assert_eq!(rig.text("return tostring(game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W))"), "true");
    rig.settle(1300);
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
    // They go up once two frames have seen them down.
    rig.settle(50);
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

#[test]
fn the_mouse_reads_the_gui_object_space_and_its_first_movement_begins_its_input() {
    // A real 0.751 client (world-input's capture): the first movement of the
    // mouse makes its InputObject in Begin (UserInputService.InputBegan and the
    // GUI object's InputBegan); later ones are Changes. PlayerMouse.X/Y are
    // GetMouseLocation less the 58 px topbar inset.
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    rig.lua(r#"
        local uis = game:GetService("UserInputService")
        local b = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui").Probe.ProbeButton
        local function moved(i) return i.UserInputType == Enum.UserInputType.MouseMovement end
        uis.InputBegan:Connect(function(i, g) if moved(i) then table.insert(_G.order, "UIS.InputBegan " .. i.UserInputState.Name .. " " .. tostring(g)) end end)
        uis.InputChanged:Connect(function(i, g) if moved(i) then table.insert(_G.order, "UIS.InputChanged " .. i.UserInputState.Name .. " " .. tostring(g)) end end)
        b.InputBegan:Connect(function(i) if moved(i) then table.insert(_G.order, "Button.InputBegan " .. i.UserInputState.Name) end end)
        b.MouseEnter:Connect(function(x, y) table.insert(_G.order, "Enter " .. x .. "," .. y) end)
        -- A desktop client prefers the keyboard and mouse from the start: the
        -- first movement changes nothing there.
        uis:GetPropertyChangedSignal("PreferredInput"):Connect(function() table.insert(_G.order, "PreferredInput " .. uis.PreferredInput.Name) end)
    "#);
    assert_eq!(rig.text("return game:GetService('UserInputService').PreferredInput.Name"), "KeyboardAndMouse");
    rig.ask("input.pointer", json!({"x": 400, "y": 250})).unwrap();
    rig.ask("input.pointer", json!({"x": 410, "y": 260})).unwrap();
    rig.settle(30);
    assert_eq!(order(&mut rig), "Enter 400,308|Button.InputBegan Begin|UIS.InputBegan Begin true|UIS.InputChanged Change true");
    let read = "local m = game:GetService('Players').LocalPlayer:GetMouse() \
        local l = game:GetService('UserInputService'):GetMouseLocation() \
        return m.X .. ',' .. m.Y .. ' ' .. l.X .. ',' .. l.Y";
    assert_eq!(rig.text(read), "410,260 410,318");
    // The executor's mousemoveabs takes window coordinates, like a real one's.
    rig.lua("mousemoveabs(500, 508)");
    assert_eq!(rig.text(read), "500,450 500,508");
}

#[test]
fn virtual_input_manager_clicks_a_button_at_window_coordinates_as_the_real_client_does() {
    // world-input's real-client capture was made with these very calls: the
    // press at window 400,308 is the button at GuiObject 400,250.
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    rig.lua(r#"
        local vim = game:GetService("VirtualInputManager")
        vim:SendMouseMoveEvent(400, 308, game)
        vim:SendMouseButtonEvent(400, 308, 0, true, game, 1)
        vim:SendMouseButtonEvent(400, 308, 0, false, game, 1)
    "#);
    rig.vm.poll().unwrap();
    let clicked = order(&mut rig);
    assert!(
        clicked.contains("Down 400,308|InputBegan 400, 250, 0|UIS.InputBegan true|Click|Up 400,308|Activated MouseButton1 0|InputEnded|UIS.InputEnded true"),
        "{clicked}"
    );
    assert!(!clicked.contains("Mouse.Button1Down"), "{clicked}");
    assert_eq!(rig.text("local m = game:GetService('Players').LocalPlayer:GetMouse() return m.X .. ',' .. m.Y"), "400,250");
    // Window 400,250 is above the button (GuiObject y 192): it reaches the world.
    rig.lua(r#"
        local vim = game:GetService("VirtualInputManager")
        vim:SendMouseButtonEvent(400, 250, 0, true, game, 1)
        vim:SendMouseButtonEvent(400, 250, 0, false, game, 1)
    "#);
    rig.vm.poll().unwrap();
    assert_eq!(order(&mut rig), "Mouse.Button1Down|UIS.InputBegan false|Mouse.Button1Up|UIS.InputEnded false");
}

#[test]
fn a_wheel_over_the_gui_keeps_the_mouse_at_its_window_point() {
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    rig.lua("mousemoveabs(400, 308)");
    rig.ask("input.scroll", json!({"x": 400, "y": 250, "delta": 1})).unwrap();
    rig.lua("mousescroll(120)");
    rig.lua("game:GetService('VirtualInputManager'):SendMouseWheelEvent(400, 308, true, game)");
    let read = "local l = game:GetService('UserInputService'):GetMouseLocation() return l.X .. ',' .. l.Y";
    assert_eq!(rig.text(read), "400,308");
}

#[test]
fn clicks_and_hovers_stay_on_the_clients_screen() {
    let mut rig = Rig::new();
    // 1920x1080 with the 58 px topbar: GuiObject y runs from -58 to 1021.
    for (x, y) in [(-1., 10.), (1920., 10.), (10., -59.), (10., 1022.)] {
        let error = rig.ask("input.click", json!({"x": x, "y": y})).unwrap_err();
        assert!(error.starts_with("That point is off the client's screen"), "{error}");
        assert!(rig.ask("input.pointer", json!({"x": x, "y": y})).is_err());
    }
    assert!(rig.ask("input.pointer", json!({"x": 1919, "y": -58})).is_ok());
    assert!(rig.ask("input.pointer", json!({"x": 0, "y": 1021})).is_ok());
    let attached = rig.ask("input.attach", json!({"client": "page_driver_inset_0123456789abcdefghij"})).unwrap();
    assert_eq!(attached["inset"], json!([0.0, 58.0]));
}

#[test]
fn the_cursor_hovers_a_click_detector_before_it_clicks_it() {
    // A real client sends MouseHoverEnter as the cursor reaches a
    // ClickDetector's part and MouseHoverLeave as it leaves; a click comes
    // between them, never alone.
    let mut rig = Rig::new();
    rig.lua(r#"
        _G.order = {}
        -- In reach of the character (the detector's 32 studs), the camera
        -- looking at it from behind the character.
        local root = game:GetService("Players").LocalPlayer.Character:FindFirstChild("HumanoidRootPart")
        local at = (root and root.Position or Vector3.zero) + Vector3.new(0, 0, -12)
        workspace.CurrentCamera.CFrame = CFrame.lookAt(at + Vector3.new(0, 0, 30), at)
        local p = Instance.new("Part")
        p.Name = "Lever"
        p.Anchored = true
        p.Size = Vector3.new(6, 6, 2)
        p.CFrame = CFrame.new(at)
        p.Parent = workspace
        local cd = Instance.new("ClickDetector")
        cd.Parent = p
        for _, name in ipairs({"MouseHoverEnter", "MouseHoverLeave", "MouseClick", "RightMouseClick"}) do
            cd[name]:Connect(function() table.insert(_G.order, name) end)
        end
    "#);
    // The window's centre (960, 540) is GuiObject 960, 482 under the topbar.
    rig.ask("input.pointer", json!({"x": 960, "y": 482})).unwrap();
    let hit = rig.ask("input.pointer", json!({"x": 962, "y": 484})).unwrap();
    assert_eq!(hit["target"]["name"], "Lever");
    rig.ask("input.click", json!({"x": 962, "y": 484})).unwrap();
    rig.settle(150);
    rig.ask("input.click", json!({"x": 962, "y": 484, "button": 2})).unwrap();
    rig.settle(150);
    rig.ask("input.pointer", json!({"x": 10, "y": 10})).unwrap();
    rig.settle(30);
    assert_eq!(order(&mut rig), "MouseHoverEnter|MouseClick|RightMouseClick|MouseHoverLeave");
    // A click straight at the part (no movement first) still hovers it first.
    rig.ask("input.click", json!({"x": 960, "y": 482})).unwrap();
    rig.settle(150);
    assert_eq!(order(&mut rig), "MouseHoverEnter|MouseClick");
}

#[test]
fn a_key_reaches_the_games_input_handlers_before_the_controls_move_the_character() {
    // A real client processes input at the start of its frame and resumes
    // what it fired there, before the render step and the simulation: a
    // game's InputBegan handler sees the key before a PlayerModule that reads
    // it in PreSimulation (as server-authority places' does with its
    // InputActions) changes Humanoid.MoveDirection and Jump.
    let mut rig = Rig::new();
    rig.lua(r#"
        _G.order = {}
        local uis = game:GetService("UserInputService")
        local run = game:GetService("RunService")
        local hum = game:GetService("Players").LocalPlayer.Character:FindFirstChildOfClass("Humanoid")
        local moving = false
        uis.InputBegan:Connect(function(i) if i.KeyCode == Enum.KeyCode.W then table.insert(_G.order, "InputBegan W") end end)
        uis.InputEnded:Connect(function(i) if i.KeyCode == Enum.KeyCode.W then table.insert(_G.order, "InputEnded W") end end)
        run.PreSimulation:Connect(function()
            local held = uis:IsKeyDown(Enum.KeyCode.W)
            if held ~= moving then
                moving = held
                hum:Move(held and Vector3.new(0, 0, -1) or Vector3.zero, false)
            end
        end)
        hum:GetPropertyChangedSignal("MoveDirection"):Connect(function()
            table.insert(_G.order, "MoveDirection " .. tostring(hum.MoveDirection))
        end)
    "#);
    let driver = "page_driver_keys_0123456789abcdefghij";
    let lease = rig.ask("input.attach", json!({"client": driver})).unwrap()["lease"].as_str().unwrap().to_owned();
    rig.ask("input.move", json!({"client": driver, "lease": lease, "sequence": 1, "direction": [0, -1]})).unwrap();
    rig.settle(100);
    rig.ask("input.move", json!({"client": driver, "lease": lease, "sequence": 2, "direction": null})).unwrap();
    rig.settle(100);
    assert_eq!(order(&mut rig), "InputBegan W|MoveDirection 0, 0, -1|InputEnded W|MoveDirection 0, 0, 0");
}

#[test]
fn the_mouse_is_always_at_a_whole_pixel_inside_the_window() {
    let mut rig = Rig::new();
    rig.lua(RECORDER);
    let read = "local m = game:GetService('Players').LocalPlayer:GetMouse() \
        local l = game:GetService('UserInputService'):GetMouseLocation() \
        return m.X .. ',' .. m.Y .. ' ' .. l.X .. ',' .. l.Y";
    // A page's scaled preview gives fractions; a real mouse never does.
    rig.ask("input.click", json!({"x": 400.4, "y": 249.6})).unwrap();
    rig.settle(150);
    assert!(order(&mut rig).starts_with("Down 400,308|InputBegan 400, 250, 0"));
    assert_eq!(rig.text(read), "400,250 400,308");
    // An executor's cursor stays on the screen, on whole pixels.
    rig.lua("mousemoveabs(500.6, 508.4)");
    assert_eq!(rig.text(read), "501,450 501,508");
    rig.lua("mousemoveabs(5000, -10)");
    assert_eq!(rig.text(read), "1919,-58 1919,0");
    rig.lua("mousemoverel(-30.4, 20.2)");
    assert_eq!(rig.text(read), "1889,-38 1889,20");
}

/// Records, at every render step (where the PlayerModule reads its keys),
/// whether Space and W are down, and the key events between. Reading it
/// (`seen`) runs a frame of its own, so a record starts with that frame's.
const KEY_FRAMES: &str = r#"
    _G.seen = {}
    local uis = game:GetService("UserInputService")
    local function key(i) return i.KeyCode == Enum.KeyCode.Space or i.KeyCode == Enum.KeyCode.W end
    uis.InputBegan:Connect(function(i) if key(i) then table.insert(_G.seen, "began " .. i.KeyCode.Name) end end)
    uis.InputEnded:Connect(function(i) if key(i) then table.insert(_G.seen, "ended " .. i.KeyCode.Name .. " " .. i.UserInputState.Name) end end)
    game:GetService("RunService"):BindToRenderStep("rove_test_keys", Enum.RenderPriority.Input.Value, function()
        local down = {}
        if uis:IsKeyDown(Enum.KeyCode.Space) then table.insert(down, "Space") end
        if uis:IsKeyDown(Enum.KeyCode.W) then table.insert(down, "W") end
        table.insert(_G.seen, "frame " .. (#down > 0 and table.concat(down, "+") or "-"))
    end)
"#;

fn seen(rig: &mut Rig) -> String {
    rig.text("local s = table.concat(_G.seen, ' | ') table.clear(_G.seen) return s")
}

fn key(code: &str, phase: &str) -> Value {
    json!({"input_type": "Keyboard", "phase": phase, "key_code": code})
}

#[test]
fn a_tap_sent_between_two_frames_is_down_for_the_frames_that_follow() {
    // A busy client (5 frames a second) gets a page's quick tap, begin and
    // end, before its next frame: the render step must still see the key
    // down, or the PlayerModule never jumps (production, 26 Dec 2026).
    let mut rig = Rig::new();
    rig.lua(KEY_FRAMES);
    let driver = "page_driver_taps_0123456789abcdefghij";
    let lease = rig.ask("input.attach", json!({"client": driver})).unwrap()["lease"].as_str().unwrap().to_owned();
    seen(&mut rig);
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 1,
        "events": [key("Space", "begin"), key("Space", "end")]})).unwrap();
    // No frame for 150 ms: the end waits for them.
    rig.without_frames(150);
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(seen(&mut rig), "frame - | began Space | frame Space | frame Space | ended Space End | frame -");
    // A tap whose begin a frame saw ends after the next one.
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [key("W", "begin")]})).unwrap();
    rig.frame();
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 3, "events": [key("W", "end")]})).unwrap();
    rig.frame();
    rig.frame();
    assert_eq!(seen(&mut rig), "frame - | began W | frame W | frame W | ended W End | frame -");
    // One that two frames saw goes up at once.
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 4, "events": [key("W", "begin")]})).unwrap();
    rig.frame();
    rig.frame();
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 5, "events": [key("W", "end")]})).unwrap();
    rig.frame();
    assert_eq!(seen(&mut rig), "frame - | began W | frame W | frame W | ended W End | frame -");
}

#[test]
fn input_after_a_waiting_end_keeps_its_order() {
    let mut rig = Rig::new();
    rig.lua(KEY_FRAMES);
    let driver = "page_driver_order_0123456789abcdefghi";
    let lease = rig.ask("input.attach", json!({"client": driver})).unwrap()["lease"].as_str().unwrap().to_owned();
    seen(&mut rig);
    // Space tapped, then W pressed, all before the next frame: W waits behind
    // Space's end, so the game sees them in the order they were pressed.
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 1,
        "events": [key("Space", "begin"), key("Space", "end")]})).unwrap();
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 2, "events": [key("W", "begin")]})).unwrap();
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(seen(&mut rig), "frame - | began Space | frame Space | frame Space | ended Space End | began W | frame W");
    // Letting go waits behind what waits, in order: the tap still reaches two
    // frames, then its end and the cancel of the rest.
    rig.ask_between_frames("input.events", json!({"client": driver, "lease": lease, "sequence": 3,
        "events": [key("Space", "begin"), key("Space", "end")]})).unwrap();
    rig.ask_between_frames("input.release", json!({"client": driver, "lease": lease, "sequence": 4})).unwrap();
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(seen(&mut rig), "frame W | began Space | frame Space+W | frame Space+W | ended Space End | ended W Cancel | frame -");
    assert_eq!(rig.text("return tostring(#game:GetService('UserInputService'):GetKeysPressed())"), "0");
}

#[test]
fn a_release_right_after_a_jump_still_jumps() {
    // A phone's Jump pressed as the other thumb leaves the stick: the Jump
    // (a one-shot) and the page's release land between the same two frames
    // of a busy client. Space still reaches two render steps before the
    // release cancels it (it used to be cancelled before any frame ran).
    let mut rig = Rig::new();
    rig.lua(KEY_FRAMES);
    let driver = "page_driver_jumprel_0123456789abcdefg";
    let lease = rig.ask("input.attach", json!({"client": driver})).unwrap()["lease"].as_str().unwrap().to_owned();
    rig.ask_between_frames("input.key", json!({"client": driver, "lease": lease, "sequence": 1, "key": "W", "down": true})).unwrap();
    for _ in 0..3 {
        rig.frame();
    }
    seen(&mut rig);
    rig.ask_between_frames("input.jump", json!({"client": driver})).unwrap();
    rig.ask_between_frames("input.release", json!({"client": driver, "lease": lease, "sequence": 2})).unwrap();
    // The jump's own release (90 to 150 ms) comes due before any frame ran.
    rig.without_frames(200);
    for _ in 0..3 {
        rig.frame();
    }
    assert_eq!(seen(&mut rig), "frame W | began Space | frame Space+W | frame Space+W | ended Space Cancel | ended W Cancel | frame -");
    assert_eq!(rig.text("return tostring(#game:GetService('UserInputService'):GetKeysPressed())"), "0");
}

#[test]
fn a_jump_on_a_slow_client_holds_space_until_two_frames_saw_it() {
    let mut rig = Rig::new();
    rig.lua(KEY_FRAMES);
    seen(&mut rig);
    rig.ask_between_frames("input.jump", json!({})).unwrap();
    // The press would end after 90 to 150 ms; no frame ran in 400.
    rig.without_frames(400);
    rig.frame();
    rig.without_frames(200);
    rig.frame();
    rig.frame();
    assert_eq!(seen(&mut rig), "frame - | began Space | frame Space | frame Space | ended Space End | frame -");
}

#[test]
fn the_holders_one_shots_keep_its_keys_held_and_heartbeats_say_what_holds_the_character() {
    let mut rig = Rig::new();
    let driver = "page_driver_quiet_0123456789abcdefghi";
    let attached = rig.ask("input.attach", json!({"client": driver})).unwrap();
    let lease = attached["lease"].as_str().unwrap().to_owned();
    assert_eq!(attached["game"]["character"]["walk_speed"], 16.);
    rig.ask("input.key", json!({"client": driver, "lease": lease, "sequence": 1, "key": "W", "down": true})).unwrap();
    let held = "return tostring(game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W))";
    rig.settle(2000);
    // A click from the page that holds the lease (a one-shot) counts as one of its calls.
    rig.ask("input.click", json!({"x": 900, "y": 700, "client": driver})).unwrap();
    rig.settle(2000);
    assert_eq!(rig.text(held), "true");
    assert!(rig.events("input").is_empty());
    rig.settle(1300);
    assert_eq!(rig.text(held), "false");
    assert_eq!(rig.events("input").len(), 1);
    // The game holds the character still: its heartbeat says so, with the frame rate.
    rig.lua("game:GetService('Players').LocalPlayer.Character:FindFirstChildOfClass('Humanoid').WalkSpeed = 0");
    let beat = rig.ask("input.heartbeat", json!({"client": driver, "lease": lease, "sequence": 2})).unwrap();
    assert_eq!(beat["focused"], true);
    let character = &beat["game"]["character"];
    assert_eq!(character["humanoid"], true);
    assert_eq!(character["walk_speed"], 0.);
    assert_eq!(character["anchored"], true);
    assert_eq!(character["server_authority"], false);
    assert_eq!(character["fallen_height"], -500.);
    rig.settle(1600);
    let beat = rig.ask("input.heartbeat", json!({"client": driver, "lease": lease, "sequence": 3})).unwrap();
    assert!(beat["game"]["fps"].as_f64().is_some_and(|fps| fps > 0.), "{beat}");
    // A Jump button needs no lease: its answer says it too.
    let jumped = rig.ask("input.jump", json!({"client": driver})).unwrap();
    assert_eq!(jumped["game"]["character"]["walk_speed"], 0.);
}
