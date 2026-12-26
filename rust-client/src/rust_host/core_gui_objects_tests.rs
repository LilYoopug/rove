use super::{Parent, DIALOG_LAYER, OBJECTS};
use crate::rust_host::{gui, install_bindings, scheduler, world::World};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn vm() -> (Lua, scheduler::SchedulerRef, Rc<RefCell<World>>) {
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":0,"nodes":[{"id":"game","class_name":"DataModel","name":"game"}]}),
            None,
        )
        .unwrap(),
    ));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    install_bindings(&lua, &world).unwrap();
    (lua, scheduler, world)
}

fn run(lua: &Lua, scheduler: &scheduler::SchedulerRef, source: &str) {
    lua.globals().set("__done", false).unwrap();
    lua.load(format!("task.spawn(function()\n{source}\n__done = true end)")).exec().unwrap();
    let report = scheduler::step(lua, scheduler, std::time::Instant::now(), std::time::Duration::from_millis(500));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(lua.globals().get::<bool>("__done").unwrap(), "the script did not finish");
}

/// Infinite Yield's `noprompts` and `showprompts` are these two statements; they used to
/// stop with `PurchasePromptApp is not a valid member of CoreGui "CoreGui"`.
#[test]
fn infinite_yields_prompt_commands_find_the_purchase_prompt() {
    let (lua, scheduler, _world) = vm();
    run(
        &lua,
        &scheduler,
        r#"
        local COREGUI = game:GetService("CoreGui")
        local prompt = COREGUI.PurchasePromptApp
        -- CorePackages PurchasePrompt, mountPurchasePrompt: a ScreenGui with
        -- { AutoLocalize = false, IgnoreGuiInset = true } and DisplayOrder 10.
        assert(prompt.ClassName == "ScreenGui" and prompt.Parent == COREGUI)
        assert(prompt.AutoLocalize == false and prompt.IgnoreGuiInset == true)
        assert(prompt.Enabled == true and prompt.DisplayOrder == 10)
        COREGUI.PurchasePromptApp.Enabled = false  -- noprompts
        assert(prompt.Enabled == false)
        COREGUI.PurchasePromptApp.Enabled = true   -- showprompts
        assert(prompt.Enabled == true)
        "#,
    );
}

#[test]
fn the_objects_core_scripts_make_at_start_are_there_with_their_class_and_properties() {
    let (lua, scheduler, _world) = vm();
    let rows = lua.create_table().unwrap();
    for object in OBJECTS {
        let parent = match object.parent {
            Parent::CoreGui => "",
            Parent::RobloxGui => "RobloxGui",
            Parent::TopLevel(name) => name,
        };
        rows.raw_push(lua.create_sequence_from([parent, object.name, object.class]).unwrap()).unwrap();
    }
    lua.globals().set("ROWS", rows).unwrap();
    run(
        &lua,
        &scheduler,
        r#"
        local core = game:GetService("CoreGui")
        for _, row in ROWS do
            local parent = if row[1] == "" then core else core[row[1]]
            local object = parent:FindFirstChild(row[2])
            assert(object, row[2] .. " is missing")
            assert(object.ClassName == row[3], row[2] .. " is a " .. object.ClassName)
            assert(object.Parent == parent)
        end
        assert(core:GetChildren()[1] == core.RobloxGui, "RobloxGui is the engine's own and comes first")

        -- The Connection CoreScript's dialog layer and its overlay (rejoin scripts wait on
        -- promptOverlay.ChildAdded for the "ErrorPrompt" frame).
        local prompts = core.RobloxPromptGui
        assert(prompts.DisplayOrder == 9 and prompts.AutoLocalize == false and prompts.Enabled == true)
        assert(prompts.OnTopOfCoreBlur == true)
        local overlay = prompts.promptOverlay
        assert(overlay.BackgroundColor3 == Color3.new(0, 0, 0) and overlay.BackgroundTransparency == 1)
        assert(overlay.Size == UDim2.new(1, 0, 1, 58) and overlay.Position == UDim2.new(0, 0, 0, -58))
        assert(overlay.Active == false and overlay.Visible == true)
        local added = {}
        overlay.ChildAdded:Connect(function(child) table.insert(added, child.Name) end)
        local dialog = Instance.new("Frame")
        dialog.Name = "ErrorPrompt"
        dialog.Parent = overlay
        assert(overlay:FindFirstChild("ErrorPrompt") == dialog)

        -- CoreScripts/NetworkPause
        local pause = core.RobloxNetworkPauseNotification
        assert(pause.DisplayOrder == 8 and pause.IgnoreGuiInset == false and pause.AutoLocalize == false)
        assert(pause.OnTopOfCoreBlur == true and core.PurchasePromptApp.OnTopOfCoreBlur == false)
        -- CoreScripts/ExperienceChatMain
        local chat = core.ExperienceChat
        assert(chat.ResetOnSpawn == false and chat.DisplayOrder == -1)
        assert(chat.ZIndexBehavior == Enum.ZIndexBehavior.Sibling)
        -- CoreScripts/PortalTeleportGUI: off until a teleport starts
        local teleport = core.TeleportEffectGui
        assert(teleport.Enabled == false and teleport.IgnoreGuiInset == true and teleport.DisplayOrder == 7)
        assert(teleport.ZIndexBehavior == Enum.ZIndexBehavior.Sibling)
        -- Modules.Captures.CapturesApp
        local carousel = core.ScreenshotsCarousel
        assert(carousel.DisplayOrder == 7 and carousel.ResetOnSpawn == false)
        assert(carousel.ScreenInsets == Enum.ScreenInsets.DeviceSafeInsets)
        assert(core.CaptureManager.DisplayOrder == 7 and core.CaptureOverlay.DisplayOrder == 5)
        assert(core.MomentsCreationFlow.DisplayOrder == 8)
        assert(core.MomentsCreationFlow.ScreenInsets == Enum.ScreenInsets.None)
        -- Modules.TopBar mounts a Folder, not a ScreenGui
        assert(core.TopBarApp:IsA("Folder") and #core.TopBarApp:GetChildren() == 0)

        -- An executor script still puts its own interface in CoreGui and finds it again.
        local mine = Instance.new("ScreenGui")
        mine.Name = "Mine"
        mine.Parent = core
        assert(core:FindFirstChild("Mine") == mine)
        "#,
    );
}

/// Infinite Yield's `antigameplaypaused`: it destroys the client's NetworkPause CoreScript
/// under RobloxGui and any that is added later.
#[test]
fn roblox_gui_holds_the_core_scripts_starter_script_adds() {
    let (lua, scheduler, _world) = vm();
    run(
        &lua,
        &scheduler,
        r#"
        local COREGUI = game:GetService("CoreGui")
        local gui = COREGUI.RobloxGui
        assert(gui:GetChildren()[1] == gui.Modules)
        assert(gui.Sounds.ClassName == "Folder" and #gui.Sounds:GetChildren() == 0)
        local pause = gui["CoreScripts/NetworkPause"]
        assert(pause.ClassName == "CoreScript" and pause:IsA("BaseScript") and pause:IsA("LuaSourceContainer"))
        assert(pause.Parent == gui and pause.Name == "CoreScripts/NetworkPause")
        local scripts = 0
        for _, child in gui:GetChildren() do
            if child.ClassName == "CoreScript" then
                scripts += 1
                assert(string.sub(child.Name, 1, 12) == "CoreScripts/", child.Name)
            end
        end
        assert(scripts == 18, scripts)
        -- They are the client's own, not a game's scripts.
        for _, item in getscripts() do
            assert(not item:IsDescendantOf(COREGUI), item:GetFullName())
        end

        local networkPaused = COREGUI.RobloxGui.ChildAdded:Connect(function(obj)
            if obj.Name == "CoreScripts/NetworkPause" then
                obj:Destroy()
            end
        end)
        COREGUI.RobloxGui["CoreScripts/NetworkPause"]:Destroy()
        assert(gui:FindFirstChild("CoreScripts/NetworkPause") == nil)
        networkPaused:Disconnect()
        "#,
    );
}

/// A game's own script sees none of it: CoreGui stays out of its reach.
#[test]
fn a_game_script_still_cannot_reach_core_gui() {
    let (lua, scheduler, _world) = vm();
    run(
        &lua,
        &scheduler,
        r#"
        assert(game:GetService("CoreGui").PurchasePromptApp)
        setthreadidentity(2)
        assert(game:FindService("CoreGui") == nil)
        local ok, service = pcall(function() return game:GetService("CoreGui") end)
        assert(ok and service == nil, tostring(service))
        assert(game.CoreGui == nil)
        "#,
    );
}

/// The dialog layer's overlay covers the whole screen. Rove's display leaves that layer
/// out: a tap still reaches the world, and nothing is drawn for it.
#[test]
fn the_dialog_layer_is_not_part_of_the_display() {
    let (lua, _scheduler, world) = vm();
    let layer = world.borrow().engine_dialog_layer.clone().expect("the dialog layer is recorded");
    assert_eq!(world.borrow().nodes.header_name(&layer).as_deref(), Some(DIALOG_LAYER));
    assert!(!gui::touch_hits_gui(&world, [400.0, 300.0]));
    lua.load(
        r#"
        local core = game:GetService("CoreGui")
        assert(#core:GetGuiObjectsAtPosition(400, 300) == 0)
        local mine = Instance.new("ScreenGui")
        mine.Parent = core
        local button = Instance.new("TextButton")
        button.Size = UDim2.fromOffset(100, 100)
        button.Position = UDim2.fromOffset(350, 250)
        button.Parent = mine
        local hits = core:GetGuiObjectsAtPosition(400, 300)
        assert(#hits == 1 and hits[1] == button)
        -- the overlay itself still answers for its own layer
        local overlay = core.RobloxPromptGui.promptOverlay
        assert(overlay.AbsoluteSize.X > 0 and overlay.AbsoluteSize.Y > 0)
        "#,
    )
    .exec()
    .unwrap();
    assert!(gui::touch_hits_gui(&world, [400.0, 300.0]), "an executor's own button still takes the tap");
}
