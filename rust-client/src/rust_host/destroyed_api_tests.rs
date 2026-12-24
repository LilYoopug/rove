//! Script calls on destroyed, unparented and client-made instances answer as
//! a real Roblox 0.751 client does. Every expectation below was read on a
//! real 0.751 client (place 192800, 24 Dec 2026) with the same calls.
use super::{
    scheduler::{self, Scheduler},
    world::{World, WorldRef},
};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

struct Session {
    lua: Lua,
    world: WorldRef,
    sched: scheduler::SchedulerRef,
    now: Instant,
}

impl Session {
    fn new() -> Self {
        let snapshot = json!({"version":1,"sequence":1,"local_player":"player",
            "services":{"Workspace":"ws","ReplicatedStorage":"rs","Players":"players"},
            "nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2},"server_owned":true},
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
            {"id":"player","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1},"server_owned":true},
            {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"player","properties":{},"server_owned":true}
        ]});
        let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(Scheduler::new()));
        scheduler::install(&lua, &sched).unwrap();
        super::install_bindings(&lua, &world).unwrap();
        lua.load(HELPERS).exec().unwrap();
        Self { lua, world, sched, now: Instant::now() }
    }

    /// Runs `source` as a scheduled script, then steps the scheduler.
    fn run(&mut self, source: &str) {
        let f = self.lua.load(source).into_function().unwrap();
        scheduler::enqueue(&self.lua, f, mlua::MultiValue::new()).unwrap();
        self.step(0.05);
    }

    /// One frame: scripts, then sounds, tracks, tweens and interpolations.
    fn step(&mut self, seconds: f64) {
        self.now += Duration::from_secs_f64(seconds);
        let report = scheduler::step(&self.lua, &self.sched, self.now, Duration::from_millis(200));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        super::playback::step(&self.lua, &self.world, seconds).unwrap();
    }

    /// Delivers a looped 2 s clip for every track loaded from `reference`.
    fn load_clip(&self, reference: &str) {
        super::playback::complete_animation_requests(&self.lua, &json!([{"reference":reference,"clip":{
            "version":1,"kind":"KeyframeSequence","length":2.0,"looped":true,"priority":null,
            "keyframes":[{"time":0.0,"name":"Keyframe","markers":[]}]}}])).unwrap();
    }

    /// The checks that read something else than the real client did.
    fn misses(&self) -> Vec<String> {
        self.lua.load("return table.concat(MISSES, '\\n')").eval::<String>().unwrap()
            .lines().map(str::to_owned).collect()
    }

    fn assert_matches(&self) {
        let misses = self.misses();
        assert!(misses.is_empty(), "{}", misses.join("\n"));
    }
}

const HELPERS: &str = r#"
MISSES = {}
function fmt(v)
    local t = typeof(v)
    if t == "Instance" then return "I:" .. v.ClassName .. ":" .. v.Name end
    if t == "EnumItem" then return tostring(v) end
    if t == "Vector3" then return string.format("V3(%.3f,%.3f,%.3f)", v.X, v.Y, v.Z) end
    if t == "Vector2" then return string.format("V2(%.3f,%.3f)", v.X, v.Y) end
    if t == "table" then return "table#" .. #v end
    return t .. ":" .. tostring(v)
end
function check(name, got, want)
    if got ~= want then table.insert(MISSES, name .. ": got " .. got .. ", real " .. want) end
end
-- "ok <values>" or "error <message>", as the oracle probe printed them.
function call(f, ...)
    local r = table.pack(pcall(f, ...))
    if not r[1] then return "error " .. tostring(r[2]) end
    local parts = {}
    for i = 2, r.n do table.insert(parts, fmt(r[i])) end
    return "ok " .. table.concat(parts, ", ")
end
function rig(parent)
    local m = Instance.new("Model")
    m.Name = "Rig"
    local root = Instance.new("Part")
    root.Name = "HumanoidRootPart"
    root.Size = Vector3.new(2, 2, 1)
    root.Anchored = true
    root.CFrame = CFrame.new(-5000, 900, 5000)
    root.Parent = m
    m.PrimaryPart = root
    local h = Instance.new("Humanoid")
    h.Parent = m
    m.Parent = parent
    return m, h, root
end
function dead(class, parent)
    local x = Instance.new(class)
    x.Parent = parent or workspace
    x:Destroy()
    return x
end
"#;

#[test]
fn a_destroyed_bindable_function_keeps_its_callback_and_its_callers() {
    let mut s = Session::new();
    s.run(r#"
        local set = Instance.new("BindableFunction")
        set.OnInvoke = function() return 42 end
        set:Destroy()
        check("callback set before Destroy", call(set.Invoke, set), "ok number:42")

        local late = dead("BindableFunction")
        check("OnInvoke set after Destroy", call(function() late.OnInvoke = function(x) return x end end), "ok ")
        check("Invoke after that", call(late.Invoke, late, 7), "ok number:7")

        bare = dead("BindableFunction")
        bareCaller = coroutine.create(function() return bare:Invoke() end)
        coroutine.resume(bareCaller)

        waiting = Instance.new("BindableFunction")
        waitingResult = nil
        waitingCaller = task.spawn(function() waitingResult = waiting:Invoke(9) end)
        waiting:Destroy()
    "#);
    s.step(0.5);
    s.run(r#"
        -- No callback: the caller waits, destroyed or not.
        check("destroyed, no callback", coroutine.status(bareCaller), "suspended")
        check("waiting through Destroy", coroutine.status(waitingCaller), "suspended")
        waiting.OnInvoke = function(x) return x end
    "#);
    s.step(0.05);
    s.run(r#"check("dispatched once OnInvoke is set", fmt(waitingResult), "number:9")"#);
    s.assert_matches();
}

#[test]
fn a_destroyed_sound_plays_and_reads_back_playing() {
    let mut s = Session::new();
    s.run(r#"
        local sound = Instance.new("Sound")
        sound.SoundId = "rbxassetid://9118823100"
        sound.Parent = workspace
        sound:Destroy()
        sound:Play()
        check("Playing after Play", fmt(sound.Playing), "boolean:true")
        check("IsPlaying after Play", fmt(sound.IsPlaying), "boolean:true")
        sound:Pause()
        sound:Resume()
        check("IsPlaying after Resume", fmt(sound.IsPlaying), "boolean:true")
        check("PlayLocalSound", call(function() game:GetService("SoundService"):PlayLocalSound(sound) end), "ok ")
    "#);
    s.assert_matches();
}

#[test]
fn a_humanoid_away_from_workspace_is_in_state_none_and_takes_no_move() {
    let mut s = Session::new();
    s.run(r#"
        local storage = game:GetService("ReplicatedStorage")
        for _, where in {"destroyed", "noParent", "replicatedStorage"} do
            local m, h = rig(if where == "replicatedStorage" then storage elseif where == "destroyed" then workspace else nil)
            if where == "destroyed" then m:Destroy() end
            check(where .. " GetState", fmt(h:GetState()), "Enum.HumanoidStateType.None")
            check(where .. " ChangeState", call(h.ChangeState, h, Enum.HumanoidStateType.Jumping), "ok ")
            check(where .. " state after ChangeState", fmt(h:GetState()), "Enum.HumanoidStateType.None")
            h:Move(Vector3.new(1, 0, 0))
            local moves = where == "replicatedStorage"
            check(where .. " MoveDirection", fmt(h.MoveDirection), if moves then "V3(1.000,0.000,0.000)" else "V3(0.000,0.000,0.000)")
            check(where .. " GetMoveVelocity", fmt(h:GetMoveVelocity()), if moves then "V3(16.000,0.000,0.000)" else "V3(0.000,0.000,0.000)")
            local tool = Instance.new("Tool")
            Instance.new("Part", tool).Name = "Handle"
            check(where .. " EquipTool", call(h.EquipTool, h, tool), "ok ")
            check(where .. " tool parent", fmt(tool.Parent), if moves then "I:Model:Rig" else "nil:nil")
            check(where .. " UnequipTools", call(h.UnequipTools, h), "ok ")
        end
        local m, h = rig(workspace)
        check("in Workspace GetState", fmt(h:GetState()), "Enum.HumanoidStateType.Running")
    "#);
    s.assert_matches();
}

#[test]
fn a_destroyed_humanoid_keeps_its_properties_and_methods() {
    let mut s = Session::new();
    s.run(r#"
        local m, h = rig(workspace)
        local part = Instance.new("Part", workspace)
        part:Destroy()
        m:Destroy()
        check("TakeDamage", call(h.TakeDamage, h, 10), "ok ")
        check("Health after TakeDamage", fmt(h.Health), "number:90")
        check("Health and MaxHealth", call(function() h.MaxHealth = 150; h.Health = 50; return h.Health, h.MaxHealth end),
            "ok number:50, number:150")
        check("SetStateEnabled", call(h.SetStateEnabled, h, Enum.HumanoidStateType.Jumping, false), "ok ")
        check("GetStateEnabled", fmt(h:GetStateEnabled(Enum.HumanoidStateType.Jumping)), "boolean:false")
        check("WalkToPart", call(function() h.WalkToPart = part; return h.WalkToPart == part end), "ok boolean:true")
        local hat = Instance.new("Accessory")
        check("AddAccessory", call(h.AddAccessory, h, hat), "ok ")
        check("accessory parent", fmt(hat.Parent), "nil:nil")
        check("RemoveAccessories", call(h.RemoveAccessories, h), "ok ")
        check("BuildRigFromAttachments", call(h.BuildRigFromAttachments, h), "error Humanoid has no HumanoidRootPart.")
        check("bare BuildRigFromAttachments", call(function() Instance.new("Humanoid"):BuildRigFromAttachments() end),
            "error Humanoid has no HumanoidRootPart.")
        local unparented, other = rig(nil)
        check("unparented BuildRigFromAttachments", call(other.BuildRigFromAttachments, other), "ok ")
        for name, humanoid in {destroyed = h, noParent = other} do
            check(name .. " ApplyDescription", call(humanoid.ApplyDescription, humanoid, Instance.new("HumanoidDescription")),
                "error Humanoid::ApplyDescription() DataModel was not available")
        end
        check("ApplyDescription(nil)", call(other.ApplyDescription, other, nil), "error Argument 1 missing or nil")
        -- A seat or Humanoid away from Workspace seats nothing.
        local seat = Instance.new("Seat")
        seat.Anchored = true
        seat.Parent = workspace
        check("Seat:Sit(destroyed Humanoid)", call(function() seat:Sit(h); return seat.Occupant end), "ok nil:nil")
        check("Seat:Sit(Humanoid under a parentless model)", call(function() seat:Sit(other); return seat.Occupant, other.SeatPart end), "ok nil:nil, nil:nil")
        local deadSeat = dead("Seat")
        local _, standing = rig(workspace)
        check("destroyed Seat:Sit", call(function() deadSeat:Sit(standing); return deadSeat.Occupant, standing.SeatPart end), "ok nil:nil, nil:nil")
    "#);
    s.assert_matches();
}

#[test]
fn load_animation_works_on_any_animator() {
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        check("bare Animator", call(function() return Instance.new("Animator"):LoadAnimation(a) end), "ok I:AnimationTrack:Animation")
        local m, h = rig(workspace)
        m:Destroy()
        check("destroyed Humanoid", call(h.LoadAnimation, h, a), "ok I:AnimationTrack:Animation")
        check("Animator made for it", fmt(h:FindFirstChildOfClass("Animator")), "I:Animator:Animator")
        local _, unparented = rig(nil)
        check("unparented Humanoid", call(unparented.LoadAnimation, unparented, a), "ok I:AnimationTrack:Animation")
        check("empty id outside the DataModel", call(function() return Instance.new("Animator"):LoadAnimation(Instance.new("Animation")) end),
            "error LoadAnimation requires the asset id to not be empty")
        check("empty id on an unparented Humanoid", call(unparented.LoadAnimation, unparented, Instance.new("Animation")),
            "error LoadAnimation requires the asset id to not be empty")
        local _, standing = rig(workspace)
        local live = Instance.new("Animator", standing)
        -- An asset that has not loaded (rbxassetid://1 never does) has no
        -- animation format yet.
        local bad = Instance.new("Animation")
        bad.AnimationId = "rbxassetid://1"
        local unloaded = live:LoadAnimation(bad)
        check("GetTimeOfKeyframe before it loads", call(unloaded.GetTimeOfKeyframe, unloaded, "x"),
            "error Invalid operation for this animation format.")
    "#);
    s.assert_matches();
}

#[test]
fn a_track_whose_animator_is_destroyed_plays_without_being_stepped() {
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        local m, h = rig(workspace)
        local animator = Instance.new("Animator", h)
        track = animator:LoadAnimation(a)
        orphanAnimator = animator
        -- Not an orphan: shows the clip is loaded and tracks are stepped.
        local _, h2 = rig(workspace)
        control = Instance.new("Animator", h2):LoadAnimation(a)
    "#);
    s.load_clip("rbxassetid://507766388");
    s.run(r#"
        local animator = orphanAnimator
        animator:Destroy()
        control:Play(0)
        track:Play()
        check("IsPlaying after Play", fmt(track.IsPlaying), "boolean:true")
        check("WeightTarget after Play", fmt(track.WeightTarget), "number:1")
        track:AdjustWeight(0.5, 0)
        check("WeightTarget after AdjustWeight", fmt(track.WeightTarget), "number:0.5")
        check("WeightCurrent after AdjustWeight", fmt(track.WeightCurrent), "number:0")
        check("GetPlayingAnimationTracks", fmt(animator:GetPlayingAnimationTracks()), "table#1")
    "#);
    s.step(0.3);
    s.run(r#"
        assert(control.TimePosition > 0.25, "the clip is not stepped at all")
        check("IsPlaying later", fmt(track.IsPlaying), "boolean:true")
        check("TimePosition later", fmt(track.TimePosition), "number:0")
        check("GetTimeOfKeyframe(missing)", call(track.GetTimeOfKeyframe, track, "x"), "error Could not find a keyframe by that name!")
        track:Stop(0)
        check("Stop(0)", fmt(track.IsPlaying) .. " " .. fmt(track.WeightTarget) .. " " .. fmt(track.WeightCurrent), "boolean:false number:0 number:0")
        check("listed after Stop", fmt(orphanAnimator:GetPlayingAnimationTracks()), "table#1")
    "#);
    s.step(0.05);
    s.run(r#"
        check("listed later", fmt(orphanAnimator:GetPlayingAnimationTracks()), "table#1")
        track:Play(0, 1, 2)
        check("Play again", fmt(track.IsPlaying) .. " " .. fmt(track.Speed) .. " " .. fmt(track.WeightCurrent), "boolean:true number:2 number:0")
        track:AdjustSpeed(3)
        check("AdjustSpeed", fmt(track.Speed), "number:3")
        track.TimePosition = 1
        check("TimePosition set", fmt(track.TimePosition), "number:1")
    "#);
    s.assert_matches();
}

#[test]
fn a_track_whose_animator_left_the_data_model_is_not_stepped() {
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        local m, h = rig(workspace)
        local animator = Instance.new("Animator", h)
        track = animator:LoadAnimation(a)
        held = {m, h, animator}
    "#);
    s.load_clip("rbxassetid://507766388");
    s.run(r#"
        local m, h, animator = held[1], held[2], held[3]
        m.Parent = nil
        check("Play", call(function() track:Play(0, 1, 1); return track.IsPlaying, track.Speed end), "ok boolean:true, number:1")
        check("AdjustSpeed", call(function() track:AdjustSpeed(2); return track.Speed end), "ok number:2")
        check("AdjustWeight", call(function() track:AdjustWeight(0.5, 0); return track.WeightTarget, track.WeightCurrent end),
            "ok number:0.5, number:0")
        check("GetTimeOfKeyframe", call(track.GetTimeOfKeyframe, track, "x"), "error Could not find a keyframe by that name!")
        check("Stop", call(function() track:Stop(0); return track.IsPlaying end), "ok boolean:false")
        check("animator GetPlayingAnimationTracks", fmt(animator:GetPlayingAnimationTracks()), "table#1")
        check("humanoid GetPlayingAnimationTracks", fmt(h:GetPlayingAnimationTracks()), "table#1")
        track:Play(0)
    "#);
    s.step(0.3);
    s.run(r#"
        local m, animator = held[1], held[3]
        assert(track.TimePosition == 0, "stepped out of the DataModel")
        -- Not read on the real client: back in Workspace the track is
        -- stepped again.
        m.Parent = workspace
    "#);
    s.step(0.3);
    s.run(r#"
        assert(track.TimePosition > 0.25, "not stepped in Workspace")
        track:Stop(0)
    "#);
    s.step(0.05);
    s.run(r#"
        assert(#held[3]:GetPlayingAnimationTracks() == 0, "a stopped track in Workspace stays listed")
    "#);
    s.assert_matches();
}

#[test]
fn a_part_away_from_workspace_is_never_grounded_and_takes_no_impulse() {
    let mut s = Session::new();
    s.run(r#"
        local storage = game:GetService("ReplicatedStorage")
        local inWorkspace = "Network Ownership API can only be called from the Server."
        local away = "Can only call Network Ownership API on a part that is descendent of Workspace"
        for _, where in {"destroyed", "noParent", "replicatedStorage", "workspace"} do
            local p = Instance.new("Part")
            p.Anchored = where ~= "workspace"
            p.Parent = if where == "replicatedStorage" then storage elseif where == "noParent" then nil else workspace
            if where == "destroyed" then p:Destroy() end
            local message = if where == "workspace" then inWorkspace else away
            check(where .. " GetNetworkOwner", call(p.GetNetworkOwner, p), "error " .. message)
            check(where .. " SetNetworkOwner", call(p.SetNetworkOwner, p, nil), "error " .. message)
            check(where .. " GetNetworkOwnershipAuto", call(p.GetNetworkOwnershipAuto, p), "error " .. message)
            check(where .. " CanSetNetworkOwnership", call(p.CanSetNetworkOwnership, p), "ok boolean:false, string:" .. message)
            if where == "workspace" then
                -- A part in a WorldModel in Workspace counts as in Workspace.
                local wm = Instance.new("WorldModel", workspace)
                local q = Instance.new("Part")
                q.Anchored = true
                q.Parent = wm
                check("WorldModel part GetNetworkOwner", call(q.GetNetworkOwner, q), "error " .. inWorkspace)
                check("WorldModel part CanSetNetworkOwnership", call(q.CanSetNetworkOwnership, q), "ok boolean:false, string:" .. inWorkspace)
                check("WorldModel part IsGrounded", call(q.IsGrounded, q), "ok boolean:true")
            end
            if where ~= "workspace" then
                check(where .. " IsGrounded", call(p.IsGrounded, p), "ok boolean:false")
                p.Anchored = false
                check(where .. " ApplyImpulse", call(p.ApplyImpulse, p, Vector3.new(0, 100, 0)), "ok ")
                check(where .. " ApplyAngularImpulse", call(p.ApplyAngularImpulse, p, Vector3.new(0, 100, 0)), "ok ")
                check(where .. " ApplyImpulseAtPosition", call(p.ApplyImpulseAtPosition, p, Vector3.new(0, 100, 0), p.Position), "ok ")
                check(where .. " velocity", fmt(p.AssemblyLinearVelocity), "V3(0.000,0.000,0.000)")
                check(where .. " GetVelocityAtPosition", call(p.GetVelocityAtPosition, p, Vector3.new()), "ok V3(0.000,0.000,0.000)")
            end
        end
    "#);
    s.assert_matches();
}

#[test]
fn a_destroyed_world_model_answers_like_an_empty_one() {
    let mut s = Session::new();
    s.run(r#"
        local wm = Instance.new("WorldModel")
        local inside = Instance.new("Part")
        inside.Anchored = true
        inside.Size = Vector3.new(10, 10, 10)
        inside.Parent = wm
        wm.Parent = workspace
        wm:Destroy()
        local origin, down = Vector3.new(0, 100, 0), Vector3.new(0, -200, 0)
        check("Raycast", call(wm.Raycast, wm, origin, down), "ok nil:nil")
        check("Spherecast", call(wm.Spherecast, wm, origin, 1, down), "ok nil:nil")
        check("GetPartBoundsInBox", call(wm.GetPartBoundsInBox, wm, CFrame.new(), Vector3.new(4, 4, 4)), "ok table#0")
        check("BulkMoveTo", call(wm.BulkMoveTo, wm, {}, {}), "ok ")
        check("FindPartOnRay", call(wm.FindPartOnRay, wm, Ray.new(origin, down)),
            "ok nil:nil, V3(0.000,-100.000,0.000), V3(0.000,0.000,0.000), Enum.Material.Air")

        local gone = Instance.new("Part")
        gone.Anchored = true
        gone.CFrame = CFrame.new(-5000, 900, 5000)
        gone.Parent = workspace
        gone:Destroy()
        check("GetPartsInPart(destroyed)", call(workspace.GetPartsInPart, workspace, gone), "ok table#0")
        check("BulkMoveTo(destroyed part)", call(workspace.BulkMoveTo, workspace, {gone}, {CFrame.new(1, 2, 3)}), "ok ")
        check("destroyed part moved", fmt(gone.Position), "V3(1.000,2.000,3.000)")
        local live = Instance.new("Part")
        live.Anchored = true
        live.Parent = workspace
        local other = dead("Part")
        check("BulkMoveTo(destroyed and live)", call(function()
            workspace:BulkMoveTo({other, live}, {CFrame.new(1, 2, 3), CFrame.new(-5900, 900, 5900)})
            return other.Position, live.Position
        end), "ok V3(1.000,2.000,3.000), V3(-5900.000,900.000,5900.000)")
        -- A destroyed source part is used by its shape and CFrame.
        local target = Instance.new("Part")
        target.Anchored = true
        target.CFrame = CFrame.new(-5200, 900, 5200)
        target.Parent = workspace
        local ghost = Instance.new("Part")
        ghost.Anchored = true
        ghost.CFrame = target.CFrame
        ghost.Parent = workspace
        ghost:Destroy()
        check("GetPartsInPart(destroyed, over a live part)", call(workspace.GetPartsInPart, workspace, ghost), "ok table#1")
    "#);
    s.assert_matches();
}

#[test]
fn gui_selection_refuses_objects_away_from_the_player_gui() {
    let mut s = Session::new();
    s.run(r#"
        local GuiService = game:GetService("GuiService")
        local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
        local d = Instance.new("Frame")
        d.Name = "DeadFrame"
        d.Parent = pg
        d:Destroy()
        check("SelectedObject = destroyed", call(function() GuiService.SelectedObject = d end),
            "error Cannot set GuiService.SelectedObject to DeadFrame because it is not a descendant of a PlayerGui")
        local sgNil = Instance.new("ScreenGui")
        local fNil = Instance.new("Frame")
        fNil.Name = "NilFrame"
        fNil.Parent = sgNil
        check("SelectedObject = under a parentless ScreenGui", call(function() GuiService.SelectedObject = fNil end),
            "error Cannot set GuiService.SelectedObject to ScreenGui.NilFrame because it is not a descendant of a PlayerGui")
        local sgRS = Instance.new("ScreenGui")
        sgRS.Name = "RSGui"
        sgRS.Parent = game:GetService("ReplicatedStorage")
        local fRS = Instance.new("Frame")
        fRS.Name = "RSFrame"
        fRS.Parent = sgRS
        check("SelectedObject = in ReplicatedStorage", call(function() GuiService.SelectedObject = fRS end),
            "error Cannot set GuiService.SelectedObject to ReplicatedStorage.RSGui.RSFrame because it is not a descendant of a PlayerGui")
        local select = "error Calling GuiService:Select() on an instance that is not a descendant of a BasePlayerGui"
        check("Select(destroyed)", call(GuiService.Select, GuiService, d), select)
        check("Select(parentless ScreenGui)", call(GuiService.Select, GuiService, sgNil), select)
        check("Select(in ReplicatedStorage)", call(GuiService.Select, GuiService, sgRS), select)
        check("Select(Part)", call(GuiService.Select, GuiService, Instance.new("Part")), select)
        check("AddSelectionParent(destroyed)", call(GuiService.AddSelectionParent, GuiService, "a", d), "ok ")
        check("AddSelectionTuple(destroyed)", call(GuiService.AddSelectionTuple, GuiService, "b", d), "ok ")
        local sg = Instance.new("ScreenGui")
        local live = Instance.new("TextButton")
        live.Parent = sg
        sg.Parent = pg
        check("SelectedObject = in PlayerGui", call(function() GuiService.SelectedObject = live end), "ok ")
        GuiService.SelectedObject = nil
        check("Select(nil)", call(GuiService.Select, GuiService, nil), "error GuiService:Select() called with a nil value")
        local starter = Instance.new("ScreenGui")
        local sframe = Instance.new("Frame", starter)
        starter.Parent = game:GetService("StarterGui")
        check("SelectedObject = under StarterGui", call(function() GuiService.SelectedObject = sframe end), "ok ")
        GuiService.SelectedObject = nil
        check("Select(StarterGui ScreenGui)", call(function() GuiService:Select(starter); return GuiService.SelectedObject end), "ok nil:nil")
        local billboard = Instance.new("BillboardGui", workspace)
        local bframe = Instance.new("Frame", billboard)
        bframe.Name = "BFrame"
        check("SelectedObject = in a BillboardGui in Workspace", call(function() GuiService.SelectedObject = bframe end),
            "error Cannot set GuiService.SelectedObject to Workspace.BillboardGui.BFrame because it is not a descendant of a PlayerGui")

        local holder = Instance.new("Frame", sg)
        local layout = Instance.new("UIPageLayout", holder)
        Instance.new("Frame", holder)
        local page = Instance.new("Frame", holder)
        page:Destroy()
        check("UIPageLayout:JumpTo(destroyed)", call(layout.JumpTo, layout, page),
            "error Frame passed to PageLayout JumpTo is not part of the layout")
        local hidden = Instance.new("Frame")
        hidden.Name = "Hidden"
        hidden.Visible = false
        hidden.Parent = holder
        local outside = Instance.new("Frame", sg)
        outside.Name = "Outside"
        check("JumpTo(frame elsewhere)", call(layout.JumpTo, layout, outside), "error Outside passed to PageLayout JumpTo is not part of the layout")
        check("JumpTo(hidden page)", call(layout.JumpTo, layout, hidden), "error Hidden passed to PageLayout JumpTo is not part of the layout")
        check("JumpTo(parentless label)", call(layout.JumpTo, layout, Instance.new("TextLabel")),
            "error TextLabel passed to PageLayout JumpTo is not part of the layout")
    "#);
    s.assert_matches();
}

#[test]
fn gui_object_tweens_need_the_data_model() {
    let mut s = Session::new();
    s.run(r#"
        local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
        local refused = "error Can only tween objects in the workspace"
        local function frame(parent)
            local f = Instance.new("Frame")
            f.Parent = parent
            return f
        end
        local cases = {
            destroyed = dead("Frame", pg),
            neverParented = frame(nil),
            inNilScreenGui = frame(Instance.new("ScreenGui")),
            billboardNil = frame(Instance.new("BillboardGui")),
        }
        local removed = Instance.new("ScreenGui", pg)
        cases.unparentedFromPlayerGui = frame(removed)
        removed.Parent = nil
        for name, f in cases do
            check(name .. " TweenPosition", call(f.TweenPosition, f, UDim2.new(0, 5, 0, 5)), refused)
            check(name .. " TweenSize", call(f.TweenSize, f, UDim2.new(0, 5, 0, 5)), refused)
            check(name .. " TweenSizeAndPosition", call(f.TweenSizeAndPosition, f, UDim2.new(0, 5, 0, 5), UDim2.new()), refused)
        end
        local d = cases.destroyed
        check("destroyed, bad argument", call(d.TweenPosition, d, "x"), "error Unable to cast string to UDim2")
        check("destroyed, nil argument", call(d.TweenPosition, d, nil), "error Argument 1 missing or nil")
        check("destroyed, number argument", call(d.TweenSize, d, 5), "error Unable to cast double to UDim2")
        check("destroyed, bad second argument", call(d.TweenSizeAndPosition, d, UDim2.new(), "x"), "error Unable to cast string to UDim2")
        local liveFrame = frame(Instance.new("ScreenGui", pg))
        check("live, nil argument", call(liveFrame.TweenPosition, liveFrame, nil), "error Argument 1 missing or nil")
        local inStorage = Instance.new("ScreenGui", game:GetService("ReplicatedStorage"))
        local surface = Instance.new("SurfaceGui", workspace)
        for name, parent in {rsScreenGui = inStorage, surfaceGuiWorkspace = surface, frameDirectPlayerGui = pg,
                frameInRS = game:GetService("ReplicatedStorage"), live = Instance.new("ScreenGui", pg)} do
            local f = frame(parent)
            check(name .. " TweenPosition", call(f.TweenPosition, f, UDim2.new(0, 5, 0, 5), "Out", "Quad", 0.05, false), "ok boolean:true")
        end
    "#);
    s.assert_matches();
}

#[test]
fn other_destroyed_receivers_and_arguments() {
    let mut s = Session::new();
    s.run(r#"
        local remote = dead("RemoteEvent")
        check("destroyed OnClientEvent", call(function() return typeof(remote.OnClientEvent) end), "ok string:RBXScriptSignal")
        -- Resize grows a destroyed or parentless part from the face.
        for _, variant in {"destroyed", "noParent"} do
            local g = Instance.new("Part")
            g.Size = Vector3.new(2, 4, 6)
            g.Anchored = true
            g.CFrame = CFrame.new(-4720, 900, 5100)
            if variant == "destroyed" then
                g.Parent = workspace
                g:Destroy()
            end
            check(variant .. " Resize", call(function() return g:Resize(Enum.NormalId.Top, 1), g.Size end), "ok boolean:true, V3(2.000,5.000,6.000)")
            check(variant .. " pivot after Resize", fmt(g:GetPivot().Position), "V3(-4720.000,900.500,5100.000)")
        end
        local m = Instance.new("Model")
        local p = Instance.new("Part")
        p.Size = Vector3.new(2, 4, 6)
        p.CFrame = CFrame.new(-4780, 900, 5100)
        p.Parent = m
        m.PrimaryPart = p
        m.Parent = workspace
        check("GetModelCFrame", call(m.GetModelCFrame, m), "ok CFrame:-4780, 900, 5100, 1, 0, 0, 0, 1, 0, 0, 0, 1")
        m:Destroy()
        check("destroyed GetModelCFrame", call(m.GetModelCFrame, m), "ok CFrame:-4780, 900, 5100, 1, 0, 0, 0, 1, 0, 0, 0, 1")
        check("empty GetModelCFrame", call(Instance.new("Model").GetModelCFrame, Instance.new("Model")),
            "ok CFrame:0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1")
        -- A rotated model: the bounding box's CFrame alone.
        local r = Instance.new("Model")
        local a = Instance.new("Part")
        a.Size = Vector3.new(2, 4, 6)
        a.CFrame = CFrame.new(10, 20, 30) * CFrame.Angles(0, math.rad(40), 0)
        a.Parent = r
        local b = Instance.new("Part")
        b.Size = Vector3.new(2, 4, 6)
        b.CFrame = CFrame.new(16, 20, 30)
        b.Parent = r
        r.PrimaryPart = a
        r.Parent = workspace
        local values = table.pack(r:GetModelCFrame())
        local box = r:GetBoundingBox()
        check("rotated GetModelCFrame", tostring(values.n == 1 and values[1] == box), "true")
        check("rotated position", string.format("%.3f,%.3f,%.3f", box.X, box.Y, box.Z), "13.630,20.000,29.433")

        -- GetLimb and GetBodyPartR15 read the Humanoid's siblings by name.
        local m, h = rig(workspace)
        local hat = Instance.new("Accessory", m)
        local handle = Instance.new("Part", hat)
        handle.Name = "Head"
        local folder = Instance.new("Folder", m)
        folder.Name = "Head"
        check("GetLimb(nested Head)", call(h.GetLimb, h, handle), "error Part is not a child of Humanoid")
        check("GetLimb(Folder sibling)", call(h.GetLimb, h, folder), "ok Enum.Limb.Head")
        check("GetLimb(part elsewhere)", call(h.GetLimb, h, Instance.new("Part", workspace)), "error Part is not a child of Humanoid")
        check("GetLimb(parentless part)", call(h.GetLimb, h, Instance.new("Part")), "error Part is not a child of Humanoid")
        check("GetLimb(nil)", call(h.GetLimb, h, nil), "error GetLimb must be passed a non-nil part.")
        check("GetBodyPartR15(part elsewhere)", call(h.GetBodyPartR15, h, Instance.new("Part", workspace)),
            "error Part does not have the same parent as Humanoid")
        check("GetBodyPartR15(Folder sibling)", call(h.GetBodyPartR15, h, folder), "ok Enum.BodyPartR15.Head")
        check("GetBodyPartR15(nested Head)", call(h.GetBodyPartR15, h, handle), "error Part does not have the same parent as Humanoid")
        local bare = Instance.new("Humanoid")
        check("bare GetLimb(parentless part)", call(bare.GetLimb, bare, Instance.new("Part")), "ok Enum.Limb.Unknown")
        local onlyGone = Instance.new("Humanoid", m)
        onlyGone:Destroy()
        check("destroyed Humanoid GetLimb(its rig's part)", call(onlyGone.GetLimb, onlyGone, m.PrimaryPart), "error Part is not a child of Humanoid")

        -- MoveTo keeps the point in a destroyed part's space.
        local gone = Instance.new("Part")
        gone.Anchored = true
        gone.CFrame = CFrame.new(-5500, 900, 5600)
        gone.Parent = workspace
        gone:Destroy()
        check("MoveTo(pos, destroyed part)", call(function() h:MoveTo(Vector3.new(1, 2, 3), gone); return h.WalkToPart == gone, h.WalkToPoint end),
            "ok boolean:true, V3(5501.000,-898.000,-5597.000)")
    "#);
    s.assert_matches();
}

#[test]
fn camera_interpolate_and_zoom_to_extents_on_any_camera() {
    let mut s = Session::new();
    s.run(r#"
        local function near(a, b) return (a - b).Magnitude < 1e-3 end
        -- Two parts between the camera's point and its target.
        for _, y in {2, 6} do
            local p = Instance.new("Part")
            p.Anchored = true
            p.Size = Vector3.new(8, 1, 8)
            p.CFrame = CFrame.new(0, y, 0)
            p.Parent = workspace
        end
        local seeing = Instance.new("Camera", workspace)
        seeing.CFrame = CFrame.new(0, 10, 0)
        assert(#seeing:GetPartsObscuringTarget({Vector3.zero}, {}) == 2, "a camera in Workspace sees the parts")
        for _, variant in {"removed", "destroyed", "neverParented"} do
            local c = Instance.new("Camera")
            c.CFrame = CFrame.new(0, 10, 0)
            if variant ~= "neverParented" then
                c.Parent = workspace
                if variant == "destroyed" then c:Destroy() else c.Parent = nil end
            end
            check(variant .. " GetPartsObscuringTarget", fmt(c:GetPartsObscuringTarget({Vector3.zero}, {})), "table#0")
            check(variant .. " Interpolate(0)", call(c.Interpolate, c, CFrame.new(0, 5, 0), CFrame.new(), 0),
                "error Interpolation time must be positive.")
            c.CFrame = CFrame.new()
            c:ZoomToExtents(CFrame.new(), Vector3.new(4, 4, 4))
            check(variant .. " ZoomToExtents", tostring(near(c.CFrame.Position, Vector3.new(0, 0, 6.039))), "true")
        end
        local c = Instance.new("Camera")
        check("Interpolate(-1)", call(c.Interpolate, c, CFrame.new(0, 5, 0), CFrame.new(), -1), "error Interpolation time must be positive.")
        check("Interpolate, not Scriptable", call(c.Interpolate, c, CFrame.new(0, 5, 0), CFrame.new(), 0.5),
            "error Attempted to use interpolation with a camera mode other than scriptable.")
        for _, z in {{70, Vector3.new(2, 6, 10), Vector3.new(6.157, 2, 11.933)},
                {40, Vector3.new(4, 4, 4), Vector3.new(6.064, 2, 11.771)},
                {90, Vector3.new(10, 1, 1), Vector3.new(4.571, 2, 9.185)}} do
            local cc = Instance.new("Camera")
            cc.FieldOfView = z[1]
            cc.CFrame = CFrame.Angles(0, math.rad(30), 0)
            cc:ZoomToExtents(CFrame.new(1, 2, 3), z[2])
            check("ZoomToExtents at " .. z[1], tostring(near(cc.CFrame.Position, z[3])), "true")
            check("ZoomToExtents keeps the rotation at " .. z[1], tostring(near(cc.CFrame.LookVector, CFrame.Angles(0, math.rad(30), 0).LookVector)), "true")
        end
    "#);
    s.assert_matches();
}

// The cases below were read on a real 0.751 client in place 192800 on 24 Dec
// 2026 with rigs cloned from the player's character, every part anchored.

#[test]
fn only_an_animator_in_a_world_root_steps_its_tracks() {
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        local storage = game:GetService("ReplicatedStorage")
        local function inside(class, parent)
            local x = Instance.new(class)
            x.Parent = parent
            return x
        end
        local starter = inside("ScreenGui", game:GetService("StarterGui"))
        local surface = inside("SurfaceGui", inside("Part", workspace))
        -- Where the rig goes, and whether the real client steps its tracks.
        local places = {
            workspace = {workspace, true},
            worldModelInWorkspace = {inside("WorldModel", workspace), true},
            worldModelInReplicatedStorage = {inside("WorldModel", storage), true},
            starterGuiViewportWorldModel = {inside("WorldModel", inside("ViewportFrame", starter)), true},
            surfaceGuiViewportInWorkspace = {inside("ViewportFrame", surface), true},
            replicatedStorage = {storage, false},
            lighting = {game:GetService("Lighting"), false},
            viewportWithoutWorldModelInReplicatedStorage = {inside("ViewportFrame", storage), false},
            starterGuiViewportWithoutWorldModel = {inside("ViewportFrame", starter), false},
            parentlessWorldModel = {Instance.new("WorldModel"), false},
        }
        cases = {}
        for where, place in places do
            local m, h = rig(place[1])
            local animator = Instance.new("Animator", h)
            cases[where] = {animator, animator:LoadAnimation(a), place[2]}
        end
    "#);
    s.load_clip("rbxassetid://507766388");
    s.run(r#"
        for _, case in cases do
            case[2]:Play(0, 1, 1)
            case[2]:AdjustWeight(0.5, 0)
        end
    "#);
    s.step(0.5);
    s.run(r#"
        for where, case in cases do
            local t = case[2]
            -- IsPlaying, TimePosition moved on, WeightCurrent
            check(where .. " after 0.5 s", fmt(t.IsPlaying) .. " " .. fmt(t.TimePosition > 0.05) .. " " .. fmt(t.WeightCurrent),
                if case[3] then "boolean:true boolean:true number:0.5" else "boolean:true boolean:false number:0")
            t:Stop(0)
        end
    "#);
    s.step(0.05);
    s.step(0.05);
    s.run(r#"
        for where, case in cases do
            check(where .. " listed after Stop(0)", fmt(case[1]:GetPlayingAnimationTracks()),
                if case[3] then "table#0" else "table#1")
        end
    "#);
    s.assert_matches();
}

#[test]
fn a_track_playing_when_its_animator_goes_freezes_and_never_ends() {
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        cases = {}
        for _, kill in {"animatorDestroyed", "modelDestroyed", "humanoidDestroyed", "toReplicatedStorage"} do
            local m, h = rig(workspace)
            local animator = Instance.new("Animator", h)
            local t = animator:LoadAnimation(a)
            local case = {kill = kill, m = m, h = h, animator = animator, t = t, stopped = 0, ended = 0, destroying = 0}
            t.Stopped:Connect(function() case.stopped += 1 end)
            t.Ended:Connect(function() case.ended += 1 end)
            t.Destroying:Connect(function() case.destroying += 1 end)
            table.insert(cases, case)
        end
    "#);
    s.load_clip("rbxassetid://507766388");
    s.run("for _, case in cases do case.t:Play(0, 1, 1) end");
    s.step(0.4);
    s.run(r#"
        for _, case in cases do
            case.tp0 = case.t.TimePosition
            assert(case.tp0 > 0.05, "the clip is not stepped at all")
            if case.kill == "animatorDestroyed" then case.animator:Destroy()
            elseif case.kill == "modelDestroyed" then case.m:Destroy()
            elseif case.kill == "humanoidDestroyed" then case.h:Destroy()
            else case.m.Parent = game:GetService("ReplicatedStorage") end
        end
    "#);
    s.step(0.4);
    s.run(r#"
        for _, case in cases do
            local t = case.t
            -- IsPlaying, TimePosition moved on, WeightCurrent, WeightTarget,
            -- Stopped, Ended, Destroying, still listed
            check(case.kill .. " after 0.4 s", table.concat({fmt(t.IsPlaying), fmt(math.abs(t.TimePosition - case.tp0) > 0.05),
                fmt(t.WeightCurrent), fmt(t.WeightTarget), case.stopped, case.ended, case.destroying,
                fmt(case.animator:GetPlayingAnimationTracks())}, " "),
                "boolean:true boolean:false number:1 number:1 0 0 0 table#1")
            if case.kill == "toReplicatedStorage" then
                case.m.Parent = workspace
                case.tp1 = t.TimePosition
            end
        end
    "#);
    s.step(0.4);
    s.run(r#"
        for _, case in cases do
            if case.tp1 then
                check("back in Workspace, it goes on", fmt(math.abs(case.t.TimePosition - case.tp1) > 0.05), "boolean:true")
            end
            case.t:Stop(0)
        end
    "#);
    s.step(0.05);
    s.step(0.05);
    s.run(r#"
        for _, case in cases do
            -- Stopped, Ended, still listed: Stop(0) on a track nothing steps
            -- fires Stopped and leaves it listed, and it never ends.
            local back = case.kill == "toReplicatedStorage"
            check(case.kill .. " after Stop(0)", case.stopped .. " " .. case.ended .. " " .. fmt(case.animator:GetPlayingAnimationTracks()),
                if back then "1 1 table#0" else "1 0 table#1")
        end
    "#);
    s.assert_matches();
}

#[test]
fn world_models_answer_state_grounding_and_impulses_by_their_root() {
    let mut s = Session::new();
    s.run(r#"
        local storage = game:GetService("ReplicatedStorage")
        local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
        local inWorkspace = Instance.new("WorldModel", workspace)
        local inStorage = Instance.new("WorldModel", storage)
        local sg = Instance.new("ScreenGui", pg)
        local vf = Instance.new("ViewportFrame", sg)
        local inViewport = Instance.new("WorldModel", vf)
        local _, h = rig(inWorkspace)
        check("Humanoid in a WorldModel in Workspace", fmt(h:GetState()), "Enum.HumanoidStateType.None")
        local camera = Instance.new("Camera", workspace)
        local _, underCamera = rig(camera)
        check("Humanoid under a camera", fmt(underCamera:GetState()), "Enum.HumanoidStateType.Running")
        local _, shown = rig(inViewport)
        check("Humanoid in a ViewportFrame's WorldModel", fmt(shown:GetState()), "Enum.HumanoidStateType.None")
        shown:ChangeState(Enum.HumanoidStateType.Physics)
        check("after ChangeState", fmt(shown:GetState()), "Enum.HumanoidStateType.None")

        local away = "Can only call Network Ownership API on a part that is descendent of Workspace"
        for name, wm in {replicatedStorage = inStorage, viewport = inViewport} do
            local p = Instance.new("Part")
            p.Anchored = true
            p.Parent = wm
            check(name .. " WorldModel anchored part IsGrounded", call(p.IsGrounded, p), "ok boolean:true")
            check(name .. " WorldModel GetNetworkOwner", call(p.GetNetworkOwner, p), "error " .. away)
            check(name .. " WorldModel CanSetNetworkOwnership", call(p.CanSetNetworkOwnership, p), "ok boolean:false, string:" .. away)
        end
        local loose = Instance.new("Part", storage)
        loose.Anchored = true
        check("anchored part in ReplicatedStorage IsGrounded", call(loose.IsGrounded, loose), "ok boolean:false")
        -- A WorldModel with no parent runs nothing.
        local orphanWorld = Instance.new("WorldModel")
        local stray = Instance.new("Part")
        stray.Anchored = true
        stray.Parent = orphanWorld
        check("anchored part in a parentless WorldModel IsGrounded", call(stray.IsGrounded, stray), "ok boolean:false")
        local _, orphan = rig(orphanWorld)
        check("Humanoid in a parentless WorldModel", fmt(orphan:GetState()), "Enum.HumanoidStateType.None")
        -- A ViewportFrame is no WorldRoot: what it holds belongs to the one
        -- above it, Workspace for a SurfaceGui's.
        local vfStored = Instance.new("ViewportFrame", storage)
        local storedPart = Instance.new("Part")
        storedPart.Anchored = true
        storedPart.Parent = vfStored
        check("anchored part in a ViewportFrame in ReplicatedStorage IsGrounded", call(storedPart.IsGrounded, storedPart), "ok boolean:false")
        local surface = Instance.new("SurfaceGui", Instance.new("Part", workspace))
        local vfShown = Instance.new("ViewportFrame", surface)
        local shownPart = Instance.new("Part")
        shownPart.Anchored = true
        shownPart.Parent = vfShown
        check("anchored part in a SurfaceGui's ViewportFrame IsGrounded", call(shownPart.IsGrounded, shownPart), "ok boolean:true")
        local _, surfaceRig = rig(vfShown)
        check("Humanoid in a SurfaceGui's ViewportFrame", fmt(surfaceRig:GetState()), "Enum.HumanoidStateType.Running")

        -- A WorldModel simulates nothing: an impulse there moves nothing,
        -- even in Workspace.
        for name, wm in {workspace = inWorkspace, replicatedStorage = inStorage} do
            local q = Instance.new("Part")
            q.Anchored = false
            q.Parent = wm
            q:ApplyImpulse(Vector3.new(0, 1000, 0))
            check(name .. " WorldModel impulse", fmt(q.AssemblyLinearVelocity), "V3(0.000,0.000,0.000)")
        end
    "#);
    s.assert_matches();
}

#[test]
fn jump_to_and_apply_description_reset_use_roblox_messages() {
    let mut s = Session::new();
    s.run(r#"
        local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
        local sg = Instance.new("ScreenGui", pg)
        local holder = Instance.new("Frame", sg)
        local layout = Instance.new("UIPageLayout", holder)
        local page = Instance.new("Frame")
        page.Name = "Page1"
        page.Parent = holder
        local page2 = Instance.new("Frame")
        page2.Name = "Page2"
        page2.Parent = holder
        local folder = Instance.new("Folder")
        folder.Name = "AFolder"
        folder.Parent = holder
        -- Read on a layout that stayed alive (in ReplicatedStorage), then on
        -- one the place destroyed.
        check("JumpTo(Folder child)", call(layout.JumpTo, layout, folder), "error AFolder passed to PageLayout JumpTo is not a GuiObject")
        check("JumpTo(nil)", call(layout.JumpTo, layout, nil), "error nil Instance passed to PageLayout JumpTo")
        check("JumpTo(Part)", call(layout.JumpTo, layout, Instance.new("Part")), "error Part passed to PageLayout JumpTo is not a GuiObject")
        check("JumpTo(another Frame)", call(layout.JumpTo, layout, Instance.new("Frame")), "error Frame passed to PageLayout JumpTo is not part of the layout")
        check("JumpTo(string)", call(layout.JumpTo, layout, "x"), "error Unable to cast value to Object")
        check("JumpTo(page)", call(function() layout:JumpTo(page2); return layout.CurrentPage end), "ok I:Frame:Page2")
        -- Read with the layout and its children destroyed (the place removed
        -- the ScreenGui): the type is checked first, then the pages.
        sg:Destroy()
        check("destroyed JumpTo(Folder)", call(layout.JumpTo, layout, folder), "error AFolder passed to PageLayout JumpTo is not a GuiObject")
        check("destroyed JumpTo(page)", call(layout.JumpTo, layout, page), "error Page1 passed to PageLayout JumpTo is not part of the layout")

        local m, h = rig(workspace)
        m:Destroy()
        for _, method in {"ApplyDescriptionReset", "ApplyDescriptionAsync"} do
            check(method, call(h[method], h, Instance.new("HumanoidDescription")),
                "error Humanoid::ApplyDescription() DataModel was not available")
        end
    "#);
    s.assert_matches();
}

#[test]
fn a_held_track_of_a_forgotten_animator_stays_unstepped() {
    // The destroyed Animator's record goes once nothing holds it; a track a
    // script still holds must stay as the real client left it (see
    // a_track_playing_when_its_animator_goes_freezes_and_never_ends).
    let mut s = Session::new();
    s.run(r#"
        local a = Instance.new("Animation")
        a.AnimationId = "rbxassetid://507766388"
        local m, h = rig(workspace)
        local animator = Instance.new("Animator", h)
        held = animator:LoadAnimation(a)
        stopped, ended = 0, 0
        held.Stopped:Connect(function() stopped += 1 end)
        held.Ended:Connect(function() ended += 1 end)
    "#);
    s.load_clip("rbxassetid://507766388");
    s.run("held:Play(0, 1, 1)");
    s.step(0.4);
    s.run("tp0 = held.TimePosition; workspace.Rig:Destroy()");
    s.lua.gc_collect().unwrap();
    s.lua.gc_collect().unwrap();
    let destroyed = s.world.borrow().nodes.destroyed_ids();
    assert!(s.world.borrow_mut().forget_destroyed(&destroyed) >= 3, "the rig was not forgotten");
    s.step(0.4);
    s.step(0.4);
    s.run(r#"
        check("after 0.8 s", fmt(held.IsPlaying) .. " " .. fmt(held.TimePosition == tp0) .. " " .. stopped .. " " .. ended,
            "boolean:true boolean:true 0 0")
        held:Stop(0)
    "#);
    s.step(0.05);
    s.run(r#"check("after Stop(0)", stopped .. " " .. ended .. " " .. fmt(held.IsPlaying), "1 0 boolean:false")"#);
    s.assert_matches();
}
