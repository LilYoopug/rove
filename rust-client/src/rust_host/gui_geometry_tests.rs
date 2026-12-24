//! GUI geometry read back against a real 0.751 client (23 Dec 2026, place
//! 192800 and Work at a Pizza Place, a 1000x600 window whose topbar takes
//! 58 px). Every number asserted here is what the real client returned for
//! the same script, unless a comment says it is a model's.
use super::*;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

/// A world shaped like that client: a 1000x600 display, 58 px topbar, a
/// local player with a PlayerGui, Workspace, ReplicatedStorage and a
/// TextChatService holding its three configurations.
fn real_window_world() -> (mlua::Lua, WorldRef, super::super::scheduler::SchedulerRef) {
    let lua = mlua::Lua::new();
    let mut nodes = vec![
        json!({"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}}),
        json!({"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}}),
        json!({"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {}}),
        json!({"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}}),
        json!({"id": "core_gui", "class_name": "CoreGui", "name": "CoreGui", "parent": "game", "properties": {}}),
        json!({"id": "starter_gui", "class_name": "StarterGui", "name": "StarterGui", "parent": "game", "properties": {}}),
        json!({"id": "uis", "class_name": "UserInputService", "name": "UserInputService", "parent": "game", "properties": {}}),
        json!({"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}}),
        json!({"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}}),
        json!({"id": "tcs", "class_name": "TextChatService", "name": "TextChatService", "parent": "game", "properties": {}}),
    ];
    for class in ["ChatWindowConfiguration", "ChatInputBarConfiguration", "ChannelTabsConfiguration"] {
        nodes.push(json!({"id": class, "class_name": class, "name": class, "parent": "tcs", "properties": {}}));
    }
    let data = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "player",
        "display": {"size": [1000, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 58, 0, 0]},
        "services": {
            "Players": "players",
            "CoreGui": "core_gui",
            "StarterGui": "starter_gui",
            "UserInputService": "uis",
            "Workspace": "ws",
            "ReplicatedStorage": "rs",
            "TextChatService": "tcs"
        },
        "nodes": nodes
    });
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&data, None).unwrap()));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::errors::install(&lua).unwrap();
    super::super::enums::install(&lua).unwrap();
    super::super::numeric::install(&lua).unwrap();
    super::super::value_types::install(&lua).unwrap();
    world::install(&lua, &ctx).unwrap();
    super::super::misc_values::install(&lua, &ctx).unwrap();
    super::super::input::install(&lua, &ctx).unwrap();
    install(&lua, &ctx).unwrap();
    (lua, ctx, scheduler)
}

/// Helpers every script below uses: `frame`, and `check(name, got, want)`
/// that names the failing case.
const PRELUDE: &str = r#"
    local pg = game:GetService("Players").tester.PlayerGui
    local RS = game:GetService("ReplicatedStorage")
    sg = Instance.new("ScreenGui")
    sg.Parent = pg
    function frame(parent, size, pos, anchor, cls)
        local fr = Instance.new(cls or "Frame")
        fr.Size = size
        fr.Position = pos or UDim2.new()
        fr.AnchorPoint = anchor or Vector2.zero
        fr.Parent = parent
        return fr
    end
    -- Vector2 holds float32: a 0.6 stud side at 50 pixels a stud reads
    -- 30.0000019 on both clients, which the probes printed as 30.
    function check(name, got, want)
        local same = got == want
        if typeof(got) == "Vector2" and typeof(want) == "Vector2" then
            same = (got - want).Magnitude < 1e-4
        end
        assert(same, name .. ": got " .. tostring(got) .. ", want " .. tostring(want))
    end
    function geo(name, g, size, pos)
        check(name .. " AbsoluteSize", g.AbsoluteSize, size)
        if pos then
            check(name .. " AbsolutePosition", g.AbsolutePosition, pos)
        end
    end
"#;

fn run(lua: &mlua::Lua, body: &str) {
    lua.load(format!("{PRELUDE}\n{body}")).exec().unwrap();
}

#[test]
fn negative_sizes_keep_their_sign_and_children_lay_out_in_the_covered_rect() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V = Vector2.new
        geo("sg", sg, V(1000, 542), V(0, 0))
        local f1 = frame(sg, UDim2.new(0, -20, 0, 24), UDim2.new(0, 100, 0, 100), V(0.5, 0.5))
        geo("f1", f1, V(-20, 24), V(110, 88))
        geo("c1", frame(f1, UDim2.new(1, 0, 1, 0)), V(20, 24), V(90, 88))
        geo("c2", frame(f1, UDim2.new(0.5, 10, 0.5, 0), UDim2.new(0.5, 0, 0.5, 0), V(0.5, 0.5)), V(20, 12), V(90, 94))
        local c3 = frame(f1, UDim2.new(1, -10, 1, -30), UDim2.new(0.5, 0, 0.5, 0), V(0.5, 0.5))
        geo("c3", c3, V(10, -6), V(95, 103))
        geo("g1", frame(c3, UDim2.new(0, 10, 0, 10), UDim2.new(1, 0, 1, 0), V(1, 1)), V(10, 10), V(95, 93))
        geo("f2", frame(sg, UDim2.new(0, -50, 0, -30), UDim2.new(0, 300, 0, 300)), V(-50, -30), V(300, 300))
        geo("f3", frame(sg, UDim2.new(0, -40, 0, 30), UDim2.new(0, 300, 0, 300), V(1, 0)), V(-40, 30), V(340, 300))
        local lf = frame(sg, UDim2.new(0, 200, 0, 200), UDim2.new(0, 500, 0, 100))
        local ll = Instance.new("UIListLayout")
        ll.Parent = lf
        local l1 = frame(lf, UDim2.new(0, 50, 0, -20))
        local l2 = frame(lf, UDim2.new(0, 50, 0, 30))
        geo("l1", l1, V(50, -20), V(500, 100))
        geo("l2", l2, V(50, 30), V(500, 80))
        check("AbsoluteContentSize", ll.AbsoluteContentSize, V(50, 10))
        "#,
    );
}

#[test]
fn a_gui_object_outside_any_gui_parent_sits_at_the_origin() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V = Vector2.new
        local function roots(tag, parent, origin)
            local o = origin
            geo(tag .. " r1", frame(parent, UDim2.new(0, 100, 0, 40), UDim2.new(0, 50, 0, 20)), V(100, 40), o)
            local r2 = frame(parent, UDim2.new(0.5, 100, 0.5, 40), UDim2.new(0.5, 30, 0.5, 16), V(0.25, 0.5))
            geo(tag .. " r2", r2, V(100, 40), o)
            geo(tag .. " k2", frame(r2, UDim2.new(0.5, 0, 0.5, 0), UDim2.new(0.5, 0, 0.5, 0)), V(50, 20), o + V(50, 20))
            geo(tag .. " k3", frame(r2, UDim2.new(0, 10, 0, 10), UDim2.new(1, 0, 1, 0), V(1, 1)), V(10, 10), o + V(90, 30))
            geo(tag .. " r3", frame(parent, UDim2.new(0, -30, 0, 40), UDim2.new(0, 10, 0, 10), V(0.5, 0.5)), V(-30, 40), o)
            geo(tag .. " r4", frame(parent, UDim2.new(0, 80, 0, 72), UDim2.new(1, 0, 1, 0), V(1, 1)), V(80, 72), o)
            local r5 = frame(parent, UDim2.new(0, 100, 0, 40), UDim2.new(0, 50, 0, 20), V(0.5, 0.5))
            r5.Rotation = 30
            geo(tag .. " r5", r5, V(100, 40), o)
        end
        local module = Instance.new("ModuleScript")
        module.Parent = RS
        roots("module", module, V(0, 0))
        local folder = Instance.new("Folder")
        folder.Parent = RS
        roots("RS folder", folder, V(0, 0))
        local model = Instance.new("Model")
        model.Parent = workspace
        roots("Workspace model", model, V(0, 0))
        -- Held by a ScreenGui: the screen's corner, above the topbar inset.
        local config = Instance.new("Configuration")
        config.Parent = sg
        roots("ScreenGui config", config, V(0, -58))
        -- No left inset reads 0, not -0.
        local corner = frame(config, UDim2.fromOffset(10, 10))
        assert(tostring(corner.AbsolutePosition.X) == "0", tostring(corner.AbsolutePosition))
        -- Whatever holds that parent below the ScreenGui, and whatever the
        -- ScreenGui's insets or place: still the screen's corner.
        local box = frame(sg, UDim2.fromOffset(200, 100), UDim2.fromOffset(100, 100))
        local inFrame = Instance.new("Configuration")
        inFrame.Parent = box
        geo("config in frame", frame(inFrame, UDim2.new(0.5, 40, 0.5, 30), UDim2.fromOffset(20, 10)), V(40, 30), V(0, -58))
        local outer = Instance.new("Configuration")
        outer.Parent = sg
        local inner = Instance.new("Folder")
        inner.Parent = outer
        geo("folder in config", frame(inner, UDim2.fromOffset(40, 30), UDim2.fromOffset(20, 10)), V(40, 30), V(0, -58))
        for _, insets in {"IgnoreGuiInset", "None", "RS"} do
            local layer = Instance.new("ScreenGui")
            if insets == "IgnoreGuiInset" then layer.IgnoreGuiInset = true end
            if insets == "None" then layer.ScreenInsets = Enum.ScreenInsets.None end
            layer.Parent = insets == "RS" and RS or pg
            local holder = Instance.new("Configuration")
            holder.Parent = layer
            geo("config in " .. insets, frame(holder, UDim2.fromOffset(40, 30), UDim2.fromOffset(20, 10)), V(40, 30), V(0, -58))
        end
        geo("frame in PlayerGui", frame(pg, UDim2.fromOffset(40, 30), UDim2.fromOffset(20, 10)), V(40, 30), V(0, 0))
        -- A Folder in a ScreenGui hands the ScreenGui on.
        local f = Instance.new("Folder")
        f.Parent = sg
        geo("folder r1", frame(f, UDim2.new(0, 100, 0, 40), UDim2.new(0, 50, 0, 20)), V(100, 40), V(50, 20))
        local r2 = frame(f, UDim2.new(0.5, 100, 0.5, 40), UDim2.new(0.5, 30, 0.5, 16), V(0.25, 0.5))
        geo("folder r2", r2, V(600, 311), V(380, 131.5))
        geo("folder k2", frame(r2, UDim2.new(0.5, 0, 0.5, 0), UDim2.new(0.5, 0, 0.5, 0)), V(300, 155.5), V(680, 287))
        geo("folder k3", frame(r2, UDim2.new(0, 10, 0, 10), UDim2.new(1, 0, 1, 0), V(1, 1)), V(10, 10), V(970, 432.5))
        geo("folder r3", frame(f, UDim2.new(0, -30, 0, 40), UDim2.new(0, 10, 0, 10), V(0.5, 0.5)), V(-30, 40), V(25, -10))
        geo("folder r4", frame(f, UDim2.new(0, 80, 0, 72), UDim2.new(1, 0, 1, 0), V(1, 1)), V(80, 72), V(920, 470))
        "#,
    );
}

#[test]
fn surface_and_ad_guis_size_their_canvas_from_the_part_face() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V = Vector2.new
        local PPS = Enum.SurfaceGuiSizingMode.PixelsPerStud
        local holder = Instance.new("Folder")
        holder.Parent = workspace
        local function part(size, parent)
            local p = Instance.new("Part")
            p.Size = size
            p.Parent = parent
            return p
        end
        local function surf(parent, opts)
            local s = Instance.new(opts.class or "SurfaceGui")
            if opts.pps ~= false and s:IsA("SurfaceGui") then s.SizingMode = PPS end
            if opts.pps then s.PixelsPerStud = opts.pps end
            if opts.face then s.Face = opts.face end
            if opts.canvas then s.CanvasSize = opts.canvas end
            if opts.adornee then s.Adornee = opts.adornee end
            s.Parent = parent
            return s
        end
        local N = Enum.NormalId
        local pa = part(Vector3.new(10, 6, 2), holder)
        for face, want in {Right = V(100, 300), Top = V(100, 500), Back = V(500, 300),
                Left = V(100, 300), Bottom = V(100, 500), Front = V(500, 300)} do
            local s = surf(pa, {pps = 50, face = N[face]})
            geo("pps50 " .. face, s, want, V(0, 0))
            geo("pps50 " .. face .. " kid", frame(s, UDim2.new(1, 0, 1, 0)), want, V(0, 0))
        end
        geo("pps25", surf(pa, {pps = 25, face = N.Front}), V(250, 150))
        geo("fixed 300x200", surf(pa, {pps = false, canvas = V(300, 200)}), V(300, 200))
        geo("fixed default", surf(pa, {pps = false}), V(800, 600))
        geo("pps50 canvas300x200", surf(pa, {pps = 50, canvas = V(300, 200)}), V(500, 300))
        local loose = part(Vector3.new(4, 3, 8), holder)
        local fo = Instance.new("Folder")
        fo.Parent = RS
        geo("adornee in folder", surf(fo, {pps = 50, adornee = loose}), V(200, 150))
        geo("adornee Top on pa", surf(pa, {pps = 50, face = N.Top, adornee = loose}), V(400, 200))
        geo("pps no part", surf(fo, {pps = 50}), V(800, 600))
        geo("pps no part canvas", surf(fo, {pps = 50, canvas = V(300, 200)}), V(800, 600))
        geo("fixed no part", surf(fo, {pps = false, canvas = V(300, 200)}), V(300, 200))
        geo("pps PlayerGui", surf(game:GetService("Players").tester.PlayerGui, {pps = 50}), V(800, 600))
        geo("tiny", surf(part(Vector3.new(0.001, 0.001, 0.001), holder), {pps = 50}), V(2.5, 2.5))
        geo("thin", surf(part(Vector3.new(0.04, 2, 2), holder), {pps = 50}), V(2.5, 100))
        local flat = part(Vector3.new(2, 0.02, 2), holder)
        geo("flat Front", surf(flat, {pps = 50}), V(100, 2.5))
        geo("flat Top", surf(flat, {pps = 50, face = N.Top}), V(100, 100))
        local model = Instance.new("Model")
        model.Parent = holder
        geo("Model adornee", surf(pa, {pps = 50, adornee = model}), V(800, 600))
        local unparented = Instance.new("Part")
        unparented.Size = Vector3.new(4, 3, 8)
        geo("unparented adornee", surf(pa, {pps = 50, adornee = unparented}), V(200, 150))
        -- PixelsPerStud keeps at least 1.
        for _, v in {0, -10, 0.5, 0.01} do
            local s = surf(pa, {pps = v})
            check("pps " .. v .. " reads", s.PixelsPerStud, 1)
            geo("pps " .. v, s, V(10, 6))
        end
        local s15 = surf(pa, {pps = 1.5})
        check("pps 1.5 reads", s15.PixelsPerStud, 1.5)
        geo("pps 1.5", s15, V(15, 9))
        -- At most 10000; NaN is kept.
        local big = surf(pa, {pps = math.huge})
        check("pps huge reads", big.PixelsPerStud, 10000)
        for _, c in {{20000, 10000}, {10000.5, 10000}, {1e9, 10000}, {9999.5, 9999.5}, {0.999, 1}} do
            big.PixelsPerStud = c[1]
            check("pps " .. c[1] .. " reads", big.PixelsPerStud, c[2])
        end
        big.PixelsPerStud = -math.huge
        check("pps -huge reads", big.PixelsPerStud, 1)
        big.PixelsPerStud = 0 / 0
        assert(big.PixelsPerStud ~= big.PixelsPerStud, "pps nan reads " .. tostring(big.PixelsPerStud))
        -- A negative CanvasSize is kept, and so is the size it gives.
        local neg = surf(pa, {pps = false, canvas = V(-50, 0)})
        check("negative canvas reads", neg.CanvasSize, V(-50, 0))
        geo("negative canvas", neg, V(-50, 0))
        -- A GuiObject in a Configuration in a SurfaceGui sits at 0, 0.
        local cfg = Instance.new("Configuration")
        cfg.Parent = neg
        geo("root in config in surface", frame(cfg, UDim2.fromOffset(40, 30), UDim2.fromOffset(20, 10)), V(40, 30), V(0, 0))
        local att = Instance.new("Attachment")
        att.Parent = pa
        geo("under attachment", surf(att, {pps = 50}), V(800, 600))
        local s1 = surf(pa, {pps = 50})
        geo("before resize", s1, V(500, 300))
        pa.Size = Vector3.new(20, 6, 2)
        geo("after resize", s1, V(1000, 300))
        geo("kid", frame(s1, UDim2.new(0.5, 0, 0, 20), UDim2.new(0, 5, 0, 5)), V(500, 20), V(5, 5))
        geo("negative kid", frame(s1, UDim2.new(0, -40, 0, 20), UDim2.new(0, 50, 0, 5), V(0.5, 0)), V(-40, 20), V(70, 5))
        -- AdGui: 50 pixels a stud, whatever it is told.
        local p169 = part(Vector3.new(16, 9, 0.6), holder)
        geo("ad Back", surf(p169, {class = "AdGui", face = N.Back}), V(800, 450))
        geo("ad 8x4.5", surf(part(Vector3.new(8, 4.5, 0.6), holder), {class = "AdGui", face = N.Back}), V(400, 225))
        geo("ad 10x10", surf(part(Vector3.new(10, 10, 0.6), holder), {class = "AdGui"}), V(500, 500))
        geo("ad Left", surf(p169, {class = "AdGui", face = N.Left}), V(30, 450))
        geo("ad Top", surf(p169, {class = "AdGui", face = N.Top}), V(30, 800))
        geo("ad no part", surf(fo, {class = "AdGui"}), V(800, 600))
        geo("ad adornee in folder", surf(fo, {class = "AdGui", adornee = p169}), V(800, 450))
        geo("ad adornee on pa", surf(pa, {class = "AdGui", adornee = p169}), V(800, 450))
        "#,
    );
}

#[test]
fn scrolling_frames_size_the_canvas_from_their_parent_and_lay_children_on_it() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V = Vector2.new
        local function sf(name, size, canvas, bar, border, canvasWant, windowWant, auto)
            local s = Instance.new("ScrollingFrame")
            s.Size = size
            s.Position = UDim2.new(0, 10, 0, 300)
            s.CanvasSize = canvas
            s.ScrollBarThickness = bar or 12
            s.BorderSizePixel = border or 1
            if auto then s.AutomaticCanvasSize = auto end
            s.Parent = sg
            if canvasWant then
                check(name .. " AbsoluteCanvasSize", s.AbsoluteCanvasSize, canvasWant)
                check(name .. " AbsoluteWindowSize", s.AbsoluteWindowSize, windowWant)
            end
            return s
        end
        local O = UDim2.fromOffset
        sf("c0", O(100, 50), UDim2.new(), nil, nil, V(100, 50), V(100, 50))
        sf("c50x30", O(100, 50), O(50, 30), nil, nil, V(100, 50), V(100, 50))
        sf("c200x30", O(100, 50), O(200, 30), nil, nil, V(200, 50), V(100, 37))
        sf("c200x100", O(100, 50), O(200, 100), nil, nil, V(200, 100), V(87, 37))
        sf("c95x60", O(100, 50), O(95, 60), nil, nil, V(100, 60), V(87, 37))
        sf("c110x45", O(100, 50), O(110, 45), nil, nil, V(110, 50), V(87, 37))
        sf("c0x100 b0", O(100, 50), O(0, 100), 12, 0, V(100, 100), V(88, 50))
        sf("0x0 c0 bar5", O(0, 0), UDim2.new(), 5, 0, V(0, 0), V(0, 0))
        sf("0x0 c0x1 bar5", O(0, 0), O(0, 1), 5, 0, V(0, 1), V(5, 5))
        sf("3x3 c0x10 bar5", O(3, 3), O(0, 10), 5, 0, V(3, 10), V(2, 2))
        sf("-40x50 c0", O(-40, 50), UDim2.new(), nil, nil, V(40, 50), V(40, 50))
        sf("-100x50 c0x100", O(-100, 50), O(0, 100), 12, 0, V(100, 100), V(88, 50))
        sf("100x-50 c0", O(100, -50), UDim2.new(), 12, 0, V(100, 50), V(100, 50))
        -- CanvasSize's scale is of the ScreenGui (1000x542), like Size's.
        sf("scale x2", O(100, 50), UDim2.new(2, 0, 0, 0), 12, 0, V(2000, 50), V(100, 38))
        sf("scale y2", O(100, 50), UDim2.new(0, 0, 2, 0), 12, 0, V(100, 1084), V(88, 50))
        local auto = sf("autoY", O(100, 50), UDim2.new(), 12, 0, nil, nil, Enum.AutomaticSize.Y)
        frame(auto, UDim2.new(1, 0, 0, 300))
        check("autoY canvas", auto.AbsoluteCanvasSize, V(100, 300))
        check("autoY window", auto.AbsoluteWindowSize, V(88, 50))
        -- Of the parent, not the ScreenGui: {1,0},{1,0} in a 300x200 frame.
        local holder = frame(sg, O(300, 200), O(50, 50))
        local inHolder = Instance.new("ScrollingFrame")
        inHolder.Size = O(100, 50)
        inHolder.CanvasSize = UDim2.new(1, 0, 1, 0)
        inHolder.Parent = holder
        check("canvas of parent", inHolder.AbsoluteCanvasSize, V(300, 200))
        local half = sf("half of sg", UDim2.new(0.5, 0, 0.5, 0), UDim2.new(0.5, 0, 0.5, 0), 12, 0, V(500, 271), V(500, 271))
        check("half of sg size", half.AbsoluteSize, V(500, 271))
        -- CanvasPosition moves the children; a disabled frame keeps its
        -- canvas; UIPadding and UIListLayout work on the canvas.
        local moved = sf("moved", O(100, 50), O(0, 500), 12, 0)
        moved.Position = O(200, 100)
        local item = frame(moved, O(20, 20), O(5, 150))
        moved.CanvasPosition = V(0, 100)
        geo("scrolled kid", item, V(20, 20), V(205, 150))
        local off = sf("disabled", O(100, 50), UDim2.new(0, 0, 2, 0), 12, 0)
        off.Position = O(10, 10)
        off.ScrollingEnabled = false
        geo("disabled kid", frame(off, UDim2.new(1, 0, 1, 0)), V(100, 1084), V(10, 10))
        local padded = sf("padded", O(100, 50), O(0, 200), 12, 0)
        padded.Position = O(10, 10)
        local pad = Instance.new("UIPadding")
        pad.PaddingLeft = UDim.new(0, 10)
        pad.PaddingTop = UDim.new(0, 10)
        pad.Parent = padded
        geo("padded kid", frame(padded, UDim2.new(1, 0, 1, 0)), V(90, 190), V(20, 20))
        local listed = sf("listed", O(100, 50), UDim2.new(0, 0, 0.5, 0), 12, 0)
        listed.Position = O(10, 10)
        local list = Instance.new("UIListLayout")
        list.HorizontalAlignment = Enum.HorizontalAlignment.Center
        list.Parent = listed
        geo("list kid", frame(listed, O(20, 20)), V(20, 20), V(50, 10))
        -- Children take their scale of the canvas.
        for _, c in {{UDim2.new(0, 0, 2, 0), V(100, 1084), V(50, 542)},
                {UDim2.new(), V(100, 50), V(50, 25)},
                {UDim2.fromOffset(300, 0), V(300, 50), V(150, 25)}} do
            local s = sf("kids", O(100, 50), c[1], 12, 0)
            check("kids canvas", s.AbsoluteCanvasSize, c[2])
            local full = frame(s, UDim2.new(1, 0, 1, 0))
            check("kid (1,1)", full.AbsoluteSize, c[2])
            check("kid (1,1) x", full.AbsolutePosition.X, 10)
            local half = frame(s, UDim2.new(0.5, 0, 0.5, 0), UDim2.new(0.5, 0, 0.5, 0))
            check("kid (.5,.5)", half.AbsoluteSize, c[3])
            check("kid (.5,.5) x", half.AbsolutePosition.X, 10 + c[2].X / 2)
            check("kid (.5,.5) y - kid (1,1) y", half.AbsolutePosition.Y - full.AbsolutePosition.Y, c[2].Y / 2)
        end
        "#,
    );
}

#[test]
fn canvas_position_moves_the_canvas_of_frames_that_do_not_scroll_or_show() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V, O = Vector2.new, UDim2.fromOffset
        local function sf(parent, enabled)
            local s = Instance.new("ScrollingFrame")
            s.Size = O(100, 50)
            s.Position = O(10, 10)
            s.CanvasSize = O(0, 500)
            s.ScrollingEnabled = enabled
            s.Parent = parent
            local k = frame(s, O(20, 20), O(5, 150))
            s.CanvasPosition = V(0, 100)
            return s, k
        end
        local off, offKid = sf(sg, false)
        check("disabled CanvasPosition", off.CanvasPosition, V(0, 100))
        check("disabled kid", offKid.AbsolutePosition, V(15, 60))
        local holder = Instance.new("ScreenGui")
        holder.Parent = RS
        local stored, storedKid = sf(holder, true)
        check("in ReplicatedStorage CanvasPosition", stored.CanvasPosition, V(0, 100))
        check("in ReplicatedStorage kid", storedKid.AbsolutePosition, V(15, 60))
        local loose = sf(nil, true)
        check("unparented CanvasPosition", loose.CanvasPosition, V(0, 100))
        local on, onKid = sf(sg, true)
        check("enabled CanvasPosition", on.CanvasPosition, V(0, 100))
        check("enabled kid", onKid.AbsolutePosition, V(15, 60))
        on.CanvasPosition = V(0, 1000)
        check("past the end", on.CanvasPosition, V(0, 450))
        off.ScrollingEnabled = true
        check("enabled later CanvasPosition", off.CanvasPosition, V(0, 100))
        check("enabled later kid", offKid.AbsolutePosition, V(15, 60))
        "#,
    );
}

fn with_text<R>(f: impl FnOnce() -> R) -> R {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("tests/fixtures");
    let text_ctx = crate::engine_text_measure::Context::new(Some(std::sync::Arc::new(
        crate::engine_services::local_text::LocalTextBackend::new(root),
    )));
    let _scope = crate::engine_text_measure::enter(&text_ctx);
    f()
}

const LABEL: &str = r#"
    function label(size, scaled, wrapped, text, ts)
        local l = Instance.new("TextLabel")
        l.Size = size
        l.Position = UDim2.new(0, 400, 0, 400)
        l.TextScaled = scaled
        l.TextWrapped = wrapped
        l.Text = text or "Welcome to my house!"
        l.Font = Enum.Font.Cartoon
        l.TextSize = ts or 24
        l.Parent = sg
        return l
    end
    function text(name, l, bounds, fits)
        check(name .. " TextBounds", l.TextBounds, bounds)
        check(name .. " TextFits", l.TextFits, fits)
    end
"#;

#[test]
fn text_bounds_keep_the_lines_that_fit_and_ignore_the_size_sign() {
    with_text(|| {
        let (lua, _ctx, _sched) = real_window_world();
        run(
            &lua,
            &format!(
                "{LABEL}{}",
                r#"
            local V, O = Vector2.new, UDim2.fromOffset
            text("wrap 20x24", label(O(20, 24), false, true, nil, 14), V(20, 14), false)
            text("wrap -20x24", label(O(-20, 24), false, true, nil, 14), V(20, 14), false)
            text("wrap 60x24", label(O(60, 24), false, true, nil, 14), V(52, 14), false)
            text("wrap -60x24", label(O(-60, 24), false, true, nil, 14), V(52, 14), false)
            text("wrap 60x28", label(O(60, 28), false, true, nil, 14), V(52, 28), false)
            text("wrap 60x27", label(O(60, 27), false, true, nil, 14), V(52, 14), false)
            text("wrap 60x-28", label(O(60, -28), false, true, nil, 14), V(52, 28), false)
            text("wrap -60x-28", label(O(-60, -28), false, true, nil, 14), V(52, 28), false)
            text("wrap 60x0", label(O(60, 0), false, true, nil, 14), V(52, 14), false)
            text("wrap 60x13", label(O(60, 13), false, true, nil, 14), V(52, 14), false)
            text("wrap 200x13", label(O(200, 13), false, true, nil, 14), V(130, 14), false)
            text("nowrap -20x24", label(O(-20, 24), false, false, nil, 14), V(130, 14), false)
            text("nowrap 20x-24", label(O(20, -24), false, false, nil, 14), V(130, 14), false)
            text("nowrap 200x-24", label(O(200, -24), false, false, nil, 14), V(130, 14), true)
            "#
            ),
        );
    });
}

#[test]
fn text_that_does_not_wrap_keeps_every_line_and_only_has_to_fit_across() {
    with_text(|| {
        let (lua, _ctx, _sched) = real_window_world();
        run(
            &lua,
            &format!(
                "{LABEL}{}",
                r#"
            local V, O = Vector2.new, UDim2.fromOffset
            -- Three lines at 14 in SourceSans: a label that does not wrap
            -- reads all of them however short it is, and fits when they fit
            -- across; one that wraps keeps the lines that fit its height.
            local function lines(name, size, wrapped, scaled, cls, body, rich)
                local l = Instance.new(cls or "TextLabel")
                l.Size = size
                -- As the probe wrote them: TextWrapped false after
                -- TextScaled true turns TextScaled off again.
                l.TextScaled = scaled
                l.TextWrapped = wrapped
                l.Font = Enum.Font.SourceSans
                l.TextSize = 14
                l.RichText = rich or false
                l.Text = body or "Line one\nLine two\nLine three"
                if l:IsA("TextBox") then
                    l.MultiLine = true
                    l.ClearTextOnFocus = false
                end
                l.Parent = sg
                return l
            end
            text("200x20", lines("200x20", O(200, 20), false, false), V(50, 42), true)
            text("200x40", lines("200x40", O(200, 40), false, false), V(50, 42), true)
            text("200x0", lines("200x0", O(200, 0), false, false), V(50, 42), true)
            text("40x20", lines("40x20", O(40, 20), false, false), V(50, 42), false)
            text("-200x20", lines("-200x20", O(-200, 20), false, false), V(50, 42), true)
            text("-40x20", lines("-40x20", O(-40, 20), false, false), V(50, 42), false)
            text("wrapped 200x20", lines("wrapped", O(200, 20), true, false), V(50, 14), false)
            text("TextBox 200x20", lines("box", O(200, 20), false, false, "TextBox"), V(50, 42), true)
            text("TextButton 200x20", lines("button", O(200, 20), false, false, "TextButton"), V(50, 42), true)
            text("TextScaled 200x20", lines("scaled", O(200, 20), false, true), V(50, 42), true)
            text("wrapped TextBox 200x20", lines("wbox", O(200, 20), true, false, "TextBox"), V(50, 14), false)
            text("wrapped TextBox 200x30", lines("wbox30", O(200, 30), true, false, "TextBox"), V(50, 28), false)
            text("wrapped TextButton 200x20", lines("wbutton", O(200, 20), true, false, "TextButton"), V(50, 14), false)
            -- One line: only the width decides, unless it wraps.
            text("Hello 200x5", lines("h1", O(200, 5), false, false, nil, "Hello"), V(26, 14), true)
            text("Hello 200x0", lines("h2", O(200, 0), false, false, nil, "Hello"), V(26, 14), true)
            text("Hello 20x5", lines("h3", O(20, 5), false, false, nil, "Hello"), V(26, 14), false)
            text("Hello wrapped 200x5", lines("h4", O(200, 5), true, false, nil, "Hello"), V(26, 14), false)
            -- RichText keeps every line, wrapped or not, and fits both ways.
            local bold = "<b>Line one</b>\nLine two\nLine three"
            text("rich 200x20", lines("r1", O(200, 20), false, false, nil, bold, true), V(50, 42), false)
            text("rich wrapped 200x20", lines("r2", O(200, 20), true, false, nil, bold, true), V(50, 42), false)
            "#
            ),
        );
    });
}

#[test]
fn text_scaled_takes_the_biggest_size_that_breaks_no_word() {
    with_text(|| {
        let (lua, _ctx, _sched) = real_window_world();
        run(
            &lua,
            &format!(
                "{LABEL}{}",
                r#"
            local V, O = Vector2.new, UDim2.fromOffset
            for _, c in {
                {O(20, 24), V(17, 12)}, {O(-20, 24), V(17, 12)}, {O(20, -24), V(17, 12)},
                {O(-20, -24), V(17, 12)}, {O(-40, 24), V(31, 24)}, {O(-100, 24), V(77, 24)},
                {O(200, 24), V(199, 22)}, {O(25, 24), V(24, 18)}, {O(30, 24), V(28, 21)},
                {O(30, 40), V(28, 21)}, {O(50, 30), V(50, 20)}, {O(15, 60), V(14, 9)},
            } do
                text("scaled " .. tostring(c[1]), label(c[1], true, true), c[2], true)
            end
            text("Welcome 20x24", label(O(20, 24), true, true, "Welcome"), V(17, 4), true)
            text("Super 20x24", label(O(20, 24), true, true, "Supercalifragilistic"), V(14, 1), true)
            text("Super 60x24", label(O(60, 24), true, true, "Supercalifragilistic"), V(56, 7), true)
            text("letters 10x40", label(O(10, 40), true, true, "a b c d e f g h"), V(10, 28), true)
            text("Hi -5x30", label(O(-5, 30), true, true, "Hi"), V(5, 5), true)
            text("Hi 0x0", label(O(0, 0), true, true, "Hi"), V(1, 1), false)
            local function font(name, size, text_, face, bounds, fits)
                local l = label(size, true, true, text_)
                l.Font = face
                text(name, l, bounds, fits)
            end
            local F = Enum.Font
            font("Hello world 50x20", O(50, 20), "Hello world", F.SourceSans, V(50, 12), true)
            font("Hello world 120x40", O(120, 40), "Hello world", F.SourceSans, V(119, 30), true)
            font("two lines", O(60, 40), "Line one\nLine two", F.SourceSans, V(60, 40), true)
            font("GothamMedium", O(80, 50), "Buy for 100 coins now", F.GothamMedium, V(78, 32), true)
            font("OK at the cap", O(300, 300), "OK", F.Arial, V(127, 100), true)
            font("empty", O(50, 20), "", F.SourceSans, V(0, 20), true)
            local capped = label(O(200, 100), true, true)
            Instance.new("UITextSizeConstraint", capped).MaxTextSize = 10
            text("MaxTextSize 10", capped, V(95, 10), true)
            local floored = label(O(20, 24), true, true)
            Instance.new("UITextSizeConstraint", floored).MinTextSize = 8
            text("MinTextSize 8", floored, V(20, 24), false)
            -- Without TextWrapped it measures at TextSize, one line, and only
            -- has to fit across.
            for _, c in {{O(20, 24), false}, {O(100, 24), false}, {O(-100, 24), false}, {O(0, 24), false},
                    {O(20, -24), false}, {O(216, 24), true}, {O(300, 24), true}, {O(300, 10), true},
                    {O(-300, -10), true}} do
                text("scaled nowrap " .. tostring(c[1]), label(c[1], true, false), V(216, 24), c[2])
            end
            text("scaled nowrap ts10", label(O(20, 24), true, false, nil, 10), V(95, 10), false)
            text("scaled nowrap ts50", label(O(20, 24), true, false, nil, 50), V(440, 50), false)
            text("scaled nowrap ts10 300x100", label(O(300, 100), true, false, nil, 10), V(95, 10), true)
            local hello = label(O(40, 20), true, false, "Hello world", 14)
            hello.Font = Enum.Font.SourceSans
            text("scaled nowrap SourceSans", hello, V(57, 14), false)
            "#
            ),
        );
    });
}

#[test]
fn text_chat_configurations_report_where_the_chat_lays_them_out() {
    let (lua, _ctx, _sched) = real_window_world();
    run(
        &lua,
        r#"
        local V = Vector2.new
        local tcs = game:GetService("TextChatService")
        local cw = tcs.ChatWindowConfiguration
        local cb = tcs.ChatInputBarConfiguration
        local ct = tcs.ChannelTabsConfiguration
        local function chat(name, win, winAt, bar, barAt, tabs, tabsAt)
            geo(name .. " window", cw, win, winAt)
            geo(name .. " bar", cb, bar, barAt)
            geo(name .. " tabs", ct, tabs, tabsAt)
        end
        -- Work at a Pizza Place: the channel tabs show although
        -- ChannelTabsConfiguration.Enabled is false (the universe has a chat
        -- context), as in Brookhaven.
        ct.Enabled = false
        chat("pizza", V(400, 135.5), V(8, 52), V(384, 37), V(16, 187.5), V(400, 40), V(8, 4))
        ct.Enabled = true
        chat("tabs", V(400, 135.5), V(8, 52), V(384, 37), V(16, 187.5), V(400, 40), V(8, 4))
        cw.HorizontalAlignment = Enum.HorizontalAlignment.Right
        check("right", cb.AbsolutePosition, V(600, 187.5))
        cw.HorizontalAlignment = Enum.HorizontalAlignment.Center
        check("hcenter", cb.AbsolutePosition, V(308, 187.5))
        cw.HorizontalAlignment = Enum.HorizontalAlignment.Left
        cw.VerticalAlignment = Enum.VerticalAlignment.Bottom
        check("bottom", cb.AbsolutePosition, V(16, 586))
        cw.VerticalAlignment = Enum.VerticalAlignment.Center
        check("vcenter", cb.AbsolutePosition, V(16, 350.75))
        cw.VerticalAlignment = Enum.VerticalAlignment.Top
        ct.Enabled = false
        -- The model's, below: after such changes a real client keeps the
        -- window where it first laid it out. The frame is 0.4 x WidthScale of
        -- the CoreGui wide, at most 475.
        cw.WidthScale = 0.5
        chat("half width", V(200, 135.5), V(8, 52), V(184, 37), V(16, 187.5), V(200, 40), V(8, 4))
        cw.WidthScale = 1.5
        check("capped width", cw.AbsoluteSize, V(475, 135.5))
        cw.WidthScale = 1
        -- HeightScale stores 0.5..2 (real 0.751 reads 3 back as 2), so in
        -- this window the window stays under its 275 cap: 0.25 x 2 x 542.
        cw.HeightScale = 3
        check("clamped scale", cw.HeightScale, 2)
        check("tallest height", cw.AbsoluteSize, V(400, 271))
        cw.HeightScale = 1
        -- A window that is off takes its tabs with it and leaves the bar
        -- under the border.
        cw.Enabled = false
        chat("no window", V(0, 0), V(0, 0), V(384, 37), V(16, 12), V(0, 0), V(0, 0))
        cw.Enabled = true
        cb.Enabled = false
        check("no bar", cb.AbsoluteSize, V(0, 0))
        cb.Enabled = true
        "#,
    );
}

#[test]
fn legacy_chat_lays_out_no_text_chat_configuration() {
    let (lua, ctx, _sched) = real_window_world();
    world::set_engine_property(&ctx, "tcs", "ChatVersion", json!(0), None).unwrap();
    run(
        &lua,
        r#"
        local tcs = game:GetService("TextChatService")
        for _, config in {tcs.ChatWindowConfiguration, tcs.ChatInputBarConfiguration, tcs.ChannelTabsConfiguration} do
            geo(config.ClassName, config, Vector2.zero, Vector2.zero)
        end
        "#,
    );
}
