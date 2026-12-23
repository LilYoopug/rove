//! GuiService.TopbarInset as a real 0.751 desktop client reports it (read
//! 23 Dec 2026 in Work at a Pizza Place, a 1000x600 window): it starts 120 px
//! in with the Chat CoreGui off and 164 px in with it on (the topbar's chat
//! icon). No other CoreGuiType moves it, and SetCore("TopbarEnabled", false)
//! changes neither it nor GetGuiInset.

use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn client() -> (Lua, Rc<RefCell<scheduler::Scheduler>>, super::world::WorldRef) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "p",
        "display": {"size": [1000, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 58, 0, 0]},
        "services": {"Workspace": "ws", "Players": "players", "StarterGui": "sg", "GuiService": "gs"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "sg", "class_name": "StarterGui", "name": "StarterGui", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "gs", "class_name": "GuiService", "name": "GuiService", "parent": "game", "properties": {}, "server_owned": true},
            {"id": "p", "class_name": "Player", "name": "Tester", "parent": "players", "properties": {}, "server_owned": true},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "p", "properties": {}, "server_owned": true}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    (lua, sched, world)
}

fn run(lua: &Lua, sched: &Rc<RefCell<scheduler::Scheduler>>, source: &str) {
    lua.load(source).exec().unwrap();
    let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn the_inset_moves_with_the_chat_icon_and_nothing_else() {
    let (lua, sched, _world) = client();
    run(&lua, &sched, r#"
        local gs = game:GetService("GuiService")
        local sg = game:GetService("StarterGui")
        local function inset()
            local r = gs.TopbarInset
            return string.format("%g,%g,%g,%g", r.Min.X, r.Min.Y, r.Max.X, r.Max.Y)
        end
        local function check(name, want)
            local got = inset()
            assert(got == want, name .. ": got " .. got .. ", want " .. want)
        end
        check("chat on by default", "164,0,1000,58")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
        check("chat off", "120,0,1000,58")
        for _, kind in {"PlayerList", "Backpack", "EmotesMenu", "Health", "SelfView", "Captures", "ExperienceShop"} do
            sg:SetCoreGuiEnabled(Enum.CoreGuiType[kind], true)
            check(kind .. " on", "120,0,1000,58")
            sg:SetCoreGuiEnabled(Enum.CoreGuiType[kind], false)
            check(kind .. " off", "120,0,1000,58")
        end
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.All, true)
        check("all on", "164,0,1000,58")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
        check("all on, chat off", "120,0,1000,58")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Chat, true)
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.ExperienceShop, false)
        check("all on, shop off", "164,0,1000,58")
        sg:SetCore("TopbarEnabled", false)
        check("topbar off", "164,0,1000,58")
        local inset, _ = gs:GetGuiInset()
        assert(inset == Vector2.new(0, 58), tostring(inset))
        sg:SetCore("TopbarEnabled", true)
        check("topbar on", "164,0,1000,58")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.All, false)
        check("all off", "120,0,1000,58")
    "#);
}

#[test]
fn listeners_and_topbar_safe_layouts_follow_the_chat_icon() {
    let (lua, sched, world) = client();
    // A session hands each frame's effects to the host; the inset stays.
    let frame = || drop(world.borrow_mut().take_frame_effects(false));
    run(&lua, &sched, r#"
        local gs = game:GetService("GuiService")
        changes = 0
        gs:GetPropertyChangedSignal("TopbarInset"):Connect(function() changes += 1 end)
        local s = Instance.new("ScreenGui")
        s.ScreenInsets = Enum.ScreenInsets.TopbarSafeInsets
        s.Parent = game:GetService("Players").LocalPlayer.PlayerGui
        screen = s
        assert(s.AbsolutePosition == Vector2.new(164, -58), tostring(s.AbsolutePosition))
        assert(s.AbsoluteSize == Vector2.new(836, 58), tostring(s.AbsoluteSize))
        game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
    "#);
    frame();
    run(&lua, &sched, r#"
        assert(changes == 1, "changes " .. changes)
        assert(game:GetService("GuiService").TopbarInset.Min.X == 120)
        assert(screen.AbsolutePosition == Vector2.new(120, -58), tostring(screen.AbsolutePosition))
        assert(screen.AbsoluteSize == Vector2.new(880, 58), tostring(screen.AbsoluteSize))
        -- Turning a type off again, or another type, moves nothing.
        local sg = game:GetService("StarterGui")
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
        sg:SetCoreGuiEnabled(Enum.CoreGuiType.PlayerList, false)
    "#);
    run(&lua, &sched, r#"
        assert(changes == 1, "changes " .. changes)
        game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Chat, true)
    "#);
    run(&lua, &sched, r#"
        assert(changes == 2, "changes " .. changes)
        assert(screen.AbsolutePosition == Vector2.new(164, -58), tostring(screen.AbsolutePosition))
    "#);
}
