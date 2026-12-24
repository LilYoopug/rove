//! GUI layout a real 0.751 client keeps or computes where Rove used to raise
//! or read zeros: bad numbers (NaN, infinities), GUI trees outside the
//! DataModel, GuiObjects that lost their parent, more than one UIScale, text
//! and scroll bars under a UIScale, padding larger than its frame, and what
//! AbsoluteContentSize counts. Every expected value was read on a real
//! client in a 1000x600 window on 24 Dec 2026 (probes gui1 to gui5, kept in
//! `~/rove-gt`); `settle()` stands for the frames those probes waited.

use super::gui::layout_memory;
use super::scheduler;
use super::world::World;
use mlua::Lua;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) fn run(source: &str) {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "local_player": "player",
        "display": {"size": [1000, 600], "device_insets": [0, 0, 0, 0], "core_insets": [0, 58, 0, 0]},
        "services": {"Players": "players", "CoreGui": "core", "ReplicatedStorage": "rs", "Workspace": "ws"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game", "properties": {}},
            {"id": "player", "class_name": "Player", "name": "tester", "parent": "players", "properties": {}},
            {"id": "pg", "class_name": "PlayerGui", "name": "PlayerGui", "parent": "player", "properties": {}},
            {"id": "core", "class_name": "CoreGui", "name": "CoreGui", "parent": "game", "properties": {}},
            {"id": "rs", "class_name": "ReplicatedStorage", "name": "ReplicatedStorage", "parent": "game", "properties": {}}
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    crate::rust_host::install_bindings(&lua, &world).unwrap();
    // A frame going by: the engine lays out everything there is.
    let frame_world = Rc::clone(&world);
    let settle = lua
        .create_function(move |_, ()| {
            layout_memory::pass(&frame_world, true);
            Ok(())
        })
        .unwrap();
    lua.globals().set("settle", settle).unwrap();
    lua.load(format!("{HELPERS}\n{source}")).exec().unwrap();
    let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

const HELPERS: &str = r#"
    nan, inf = 0 / 0, math.huge
    S, P = UDim2.new, UDim2.new
    local core = game:GetService("CoreGui")
    -- A ScreenGui on screen; IgnoreGuiInset unless `inset`.
    function gui(inset)
        local sg = Instance.new("ScreenGui")
        sg.IgnoreGuiInset = not inset
        sg.Parent = core
        return sg
    end
    -- A ScreenGui that is in no DataModel.
    function loose(inset)
        local sg = Instance.new("ScreenGui")
        sg.IgnoreGuiInset = not inset
        return sg
    end
    function frame(parent, size, pos)
        local f = Instance.new("Frame")
        f.Size = size or S(0, 100, 0, 50)
        f.Position = pos or P(0, 10, 0, 20)
        f.Parent = parent
        return f
    end
    function label(parent, text, size)
        local t = Instance.new("TextLabel")
        t.Size = S(0, 200, 0, 50)
        t.Text = text or "Hello"
        t.TextSize = size or 14
        t.Font = Enum.Font.SourceSans
        t.Parent = parent
        return t
    end
    function rect(g)
        return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize)
    end
    function expect(got, want, label)
        assert(tostring(got) == want, label .. ": " .. tostring(got) .. " ~= " .. want)
    end
"#;

#[test]
fn an_object_takes_the_scale_of_its_first_uiscale_only() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local a = Instance.new("UIScale", f); a.Scale = 3
        local b = Instance.new("UIScale", f); b.Scale = 2
        expect(rect(f), "10, -38 300, 150", "first of two")
        a:Destroy()
        expect(rect(f), "10, -38 200, 100", "the second once the first is gone")
        local layer = gui()
        local x = Instance.new("UIScale", layer); x.Scale = 2
        local y = Instance.new("UIScale", layer); y.Scale = 3
        expect(rect(frame(layer)), "20, -18 200, 100", "on a layer")
    "#);
}

#[test]
fn a_scroll_bar_and_text_scale_with_the_uiscale_above_them() {
    run(r#"
        local sg = gui()
        local s = Instance.new("ScrollingFrame")
        s.Size = S(0, 100, 0, 100); s.CanvasSize = S(0, 300, 0, 300); s.Parent = sg
        expect(s.AbsoluteWindowSize, "87, 87", "bar 12 and border 1")
        s.ScrollBarThickness = 20
        expect(s.AbsoluteWindowSize, "79, 79", "bar 20")
        local u = Instance.new("UIScale", s); u.Scale = 3
        expect(s.AbsoluteWindowSize, "237, 237", "bar 21 x 3")
        expect(s.AbsoluteCanvasSize, "900, 900", "canvas")
        for _, case in ipairs({ { 1, "26, 14" }, { 1.5, "39, 21" }, { 2, "51, 28" }, { 3, "75, 42" }, { 0.5, "14, 7" } }) do
            local t = label(sg)
            local k = Instance.new("UIScale", t); k.Scale = case[1]
            expect(t.TextBounds, case[2], "text at scale " .. case[1])
        end
        local box = frame(sg, S(0, 300, 0, 100))
        local k = Instance.new("UIScale", box); k.Scale = 2
        local w = label(box, "Hello world this wraps around the label width")
        w.TextWrapped = true; w.Size = S(0, 60, 0, 100)
        expect(w.TextBounds, "111, 112", "wrapped under a scale")
    "#);
}

#[test]
fn a_nan_keeps_what_the_last_layout_wrote() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        settle()
        f.Size = S(nan, 0, 0, 50)
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "NaN size")
        f.Size = S(0, 60, 0, 30)
        expect(rect(f) .. " " .. rect(c), "10, -38 60, 30 15, -33 30, 15", "a size again")
        settle()
        f.Position = P(0, 10, nan, 0)
        expect(rect(f) .. " " .. rect(c), "10, -38 60, 30 15, -33 30, 15", "NaN position")
        f.Position = P(0, 10, 0, 20)
        settle()
        f.AnchorPoint = Vector2.new(nan, 0)
        expect(rect(f), "10, -38 60, 30", "NaN anchor")
    "#);
}

#[test]
fn a_nan_position_leaves_sizes_alone_and_places_nothing_below() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "before")
        f.Position = P(nan, 0, 0, 20)
        f.Size = S(0, 60, 0, 30)
        c.Position = P(0, 9, 0, 9)
        local n = frame(f, S(0, 8, 0, 8), P(0, 1, 0, 1))
        expect(rect(f) .. " " .. rect(c) .. " " .. rect(n), "10, -38 60, 30 15, -33 30, 15 0, -58 8, 8", "while NaN")
        f.Position = P(0, 30, 0, 40)
        expect(rect(f) .. " " .. rect(c) .. " " .. rect(n), "30, -18 60, 30 39, -9 30, 15 31, -17 8, 8", "after")
    "#);
}

#[test]
fn an_object_never_laid_out_reads_the_screen_corner() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        f.Size = S(nan, 0, 1, 0)
        expect(rect(f), "0, -58 0, 0", "NaN size from the start")
        local g = frame(sg)
        g.Size = S(nan, 0, 0, 50)
        local c = frame(g, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(g) .. " / " .. rect(c), "0, -58 0, 0 / 0, -58 0, 0", "and its child")
        local a = frame(sg)
        a.AnchorPoint = Vector2.new(nan, 0)
        expect(rect(a), "0, -58 100, 50", "NaN anchor: only the position")
        local t = Instance.new("TextLabel")
        t.Size = S(nan, 0, 0, 50); t.Text = "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans; t.Parent = sg
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits) .. " " .. rect(t), "26, 14 false 0, -58 0, 0", "text")

        -- A child made since the last layout has nothing to keep.
        local p = frame(sg)
        settle()
        local n = frame(p, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        p.Size = S(nan, 0, 0, 50)
        expect(rect(n), "0, -58 0, 0", "new child")
        settle()
        expect(rect(n), "0, -58 0, 0", "new child a frame later")

        -- Numbers mended and broken again with no layout in between were
        -- never laid out.
        local k = frame(sg)
        k.Size = S(nan, 0, 0, 50)
        expect(rect(k), "0, -58 0, 0", "bad from the start")
        k.Size = S(0, 100, 0, 50)
        k.Position = P(0, 33, 0, 44)
        k.Size = S(nan, 0, 0, 50)
        expect(rect(k), "0, -58 0, 0", "mended unseen")
        k.Size = S(0, 100, 0, 50)
        expect(rect(k), "33, -14 100, 50", "mended and read")
        k.Size = S(nan, 0, 0, 50)
        expect(rect(k), "33, -14 100, 50", "then it keeps that")
    "#);
}

#[test]
fn infinite_sizes_are_written_and_have_no_place() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0, 5), P(0, 5, 0, 5))
        f.Size = S(inf, 0, 0, 50)
        expect(rect(f) .. " / " .. rect(c), "0, -58 INF, 50 / 0, -58 0, 0", "infinite width")
        local g = frame(sg)
        g.Size = S(-inf, 0, 0, 50)
        expect(rect(g), "0, -58 -INF, 50", "negative infinite width")
        local h = frame(sg)
        h.Position = P(0, 0, inf, 0)
        expect(rect(h), "0, INF 100, 50", "an infinite position is a position")
        h.Position = P(-inf, 0, 0, 20)
        expect(rect(h), "-INF, -38 100, 50", "negative too")
        local k = frame(sg)
        k.AnchorPoint = Vector2.new(inf, 0)
        expect(rect(k), "-90, -38 100, 50", "an infinite anchor acts as 1")
    "#);
}

#[test]
fn a_nan_uiscale_freezes_the_object_and_what_it_holds() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        settle()
        local u = Instance.new("UIScale", f)
        u.Scale = nan
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "frozen")
        c.Size = S(0, 7, 0, 7)
        expect(rect(c), "15, -33 50, 25", "a new Size changes nothing meanwhile")
        u.Scale = 2
        expect(rect(f) .. " " .. rect(c), "10, -38 200, 100 20, -28 14, 14", "a scale again")
    "#);
}

#[test]
fn a_list_with_a_bad_number_places_nothing() {
    run(r#"
        local function list(first, pad)
            local sg = gui()
            local f = frame(sg, S(0, 200, 0, 200))
            local l = Instance.new("UIListLayout", f)
            if pad then l.Padding = pad end
            local a = frame(f, first)
            local b = frame(f, S(0, 10, 0, 30))
            return l, a, b
        end
        local l, a, b = list(S(0, 10, inf, 0))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "NAN, INF / 0, -58 10, INF / 0, -58 10, 30", "infinitely tall item")
        l, a, b = list(S(0, 10, nan, 0))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "NAN, NAN / 0, -58 0, 0 / 0, -58 10, 30", "NaN height")
        l, a, b = list(S(inf, 0, 0, 20))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "NAN, NAN / 0, -58 INF, 20 / 0, -58 10, 30", "infinitely wide item")
        l, a, b = list(S(0, 10, 0, 20), UDim.new(nan, 0))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "NAN, NAN / 0, -58 10, 20 / 0, -58 10, 30", "NaN padding")
        l, a, b = list(S(inf, 0, 0, 20))
        l.FillDirection = Enum.FillDirection.Horizontal
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "INF, NAN / 0, -58 INF, 20 / 0, -58 10, 30", "across, infinitely wide item")
        a.Size = S(0, 10, inf, 0)
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "NAN, NAN / 0, -58 10, INF / 0, -58 10, 30", "across, infinitely tall item")
        -- After a layout the items keep their places.
        l, a, b = list(S(0, 10, 0, 20))
        expect(tostring(l.AbsoluteContentSize) .. " " .. rect(b), "10, 50 10, -18 10, 30", "in order")
        settle()
        a.Size = S(0, 10, nan, 0)
        expect(tostring(l.AbsoluteContentSize) .. " " .. rect(a) .. " " .. rect(b), "NAN, NAN 10, -38 10, 20 10, -18 10, 30", "then NaN")
    "#);
}

#[test]
fn grids_padding_and_constraints_take_nan_as_the_engine_does() {
    run(r#"
        local sg = gui()
        local f = frame(sg, S(0, 200, 0, 200))
        local g = Instance.new("UIGridLayout", f)
        g.CellSize = S(nan, 0, 0, 20)
        local a = frame(f)
        expect(tostring(g.AbsoluteCellSize) .. " " .. tostring(g.AbsoluteContentSize) .. " / " .. rect(a), "1, 20 1, 20 / 10, -38 1, 20", "NaN cell width")
        local b = frame(f)
        g.CellSize = S(0, 50, 0, 20)
        g.CellPadding = S(nan, 0, 0, 5)
        expect(tostring(g.AbsoluteCellSize) .. " " .. tostring(g.AbsoluteContentSize) .. " " .. rect(a) .. " " .. rect(b), "50, 20 0, 45 0, -38 50, 20 0, -13 50, 20", "NaN cell padding")

        local function padded(side, value)
            local box = frame(sg, S(0, 200, 0, 100))
            local p = Instance.new("UIPadding", box)
            p[side] = value
            return frame(box, S(1, 0, 1, 0), P(0, 0, 0, 0))
        end
        expect(rect(padded("PaddingLeft", UDim.new(nan, 0))), "210, -38 0, 100", "NaN left")
        expect(rect(padded("PaddingRight", UDim.new(nan, 0))), "0, -58 0, 0", "NaN right")
        expect(rect(padded("PaddingTop", UDim.new(nan, 0))), "10, 62 200, 0", "NaN top")
        expect(rect(padded("PaddingBottom", UDim.new(nan, 0))), "0, -58 0, 0", "NaN bottom")
        expect(rect(padded("PaddingLeft", UDim.new(0, -30))), "-20, -38 230, 100", "negative left")
        expect(rect(padded("PaddingBottom", UDim.new(0, -30))), "10, -38 200, 130", "negative bottom")

        local h = frame(sg)
        local c = Instance.new("UISizeConstraint", h)
        c.MaxSize = Vector2.new(nan, inf)
        expect(tostring(c.MaxSize) .. " " .. rect(h), "NAN, INF 10, -38 100, 50", "NaN max bounds nothing")
        c.MaxSize = Vector2.new(30, nan)
        expect(rect(h), "10, -38 30, 50", "the other way still bounds")
        c.MinSize = Vector2.new(nan, 80)
        expect(rect(h), "10, -38 30, 80", "NaN min")
        local k = frame(sg)
        local ar = Instance.new("UIAspectRatioConstraint", k)
        ar.AspectRatio = nan
        expect(rect(k), "0, -58 0, 0", "NaN aspect ratio")
        ar.AspectRatio = inf
        expect(rect(k), "10, -38 100, 0", "infinite aspect ratio")
    "#);
}

#[test]
fn huge_boxes_round_as_32_bit_floats_about_their_middle() {
    run(r#"
        local sg = gui()
        local f = frame(sg, S(0, 2147483647, 0, 50))
        local c = frame(f, S(0, 20, 0, 10), P(0, 5, 0, 5))
        local d = frame(f, S(0.5, 0, 0, 10), P(0.5, 0, 0, 5))
        expect(rect(f) .. " / " .. rect(c) .. " / " .. rect(d), "0, -38 2.14748365e+09, 50 / 5, -33 20, 10 / 1.07374182e+09, -33 1.07374182e+09, 10", "huge width")
        f.Position = P(0, 2147483647, 0, 20)
        expect(rect(f) .. " / " .. rect(c) .. " / " .. rect(d), "2.14748365e+09, -38 2.14748365e+09, 50 / 2.14748365e+09, -33 20, 10 / 3.22122547e+09, -33 1.07374182e+09, 10", "and far away")
        local t = label(sg)
        t.Size = S(0, 2147483647, 0, 50)
        expect(tostring(t.TextBounds) .. " " .. rect(t), "26, 14 0, -58 2.14748365e+09, 50", "text in it")

        local function padded(side)
            local box = frame(sg, S(0, 200, 0, 100))
            Instance.new("UIPadding", box)[side] = UDim.new(0, 2147483647)
            return rect(frame(box, S(1, 0, 1, 0), P(0, 0, 0, 0)))
        end
        expect(padded("PaddingLeft"), "256, -38 2.14748339e+09, 100", "huge left padding")
        expect(padded("PaddingRight"), "-2.14748339e+09, -38 2.14748339e+09, 100", "huge right padding")
        expect(padded("PaddingTop"), "10, 6 200, 2.14748352e+09", "huge top padding")
        expect(padded("PaddingBottom"), "10, -2.14748352e+09 200, 2.14748352e+09", "huge bottom padding")
    "#);
}

#[test]
fn a_screengui_that_was_never_parented_lays_out_in_800_by_600() {
    run(r#"
        local sg = loose()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(sg) .. " / " .. rect(f) .. " / " .. rect(c), "0, 0 800, 600 / 10, 20 100, 50 / 15, 25 50, 25", "basic")
        expect(rect(frame(loose(), S(0.5, 0, 0.5, 0), P(0.25, 0, 0.25, 0))), "200, 150 400, 300", "scale of the layer")
        expect(rect(frame(loose(true), S(0.5, 0, 0.5, 0), P(0.25, 0, 0.25, 0))), "200, 150 400, 300", "insets change nothing")

        local t = label(loose())
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits) .. " " .. rect(t), "0, 0 false 0, 0 200, 50", "text is not measured")

        local box = frame(loose(), S(0, 200, 0, 200))
        local l = Instance.new("UIListLayout", box); l.Padding = UDim.new(0, 4)
        local a = frame(box, S(0, 10, 0, 20)); local b = frame(box, S(0, 10, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 54 / 10, 20 10, 20 / 10, 44 10, 30", "list")

        box = frame(loose(), S(0, 250, 0, 250))
        local g = Instance.new("UIGridLayout", box)
        frame(box); b = frame(box); c = frame(box)
        expect(tostring(g.AbsoluteCellSize) .. " " .. tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(b) .. " / " .. rect(c), "100, 100 205, 205 2, 2 / 115, 20 100, 100 / 10, 125 100, 100", "grid")

        box = frame(loose(), S(0, 200, 0, 200))
        local p = Instance.new("UIPadding", box); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0.1, 0)
        expect(rect(frame(box, S(1, 0, 0, 10), P(0, 0, 0, 0))), "20, 40 190, 10", "padding")

        box = frame(loose(), S(0, 100, 0, 100))
        Instance.new("UIAspectRatioConstraint", box).AspectRatio = 2
        expect(rect(box), "10, 20 100, 50", "aspect ratio")
        box = frame(loose())
        Instance.new("UISizeConstraint", box).MinSize = Vector2.new(150, 150)
        expect(rect(box), "10, 20 150, 150", "size constraint")

        local layer = loose()
        local s = Instance.new("ScrollingFrame")
        s.Size = S(0, 100, 0, 100); s.CanvasSize = S(0, 0, 0, 300); s.Parent = layer
        c = frame(s, S(0, 20, 0, 20), P(0, 0, 0, 100))
        expect(tostring(s.AbsoluteCanvasSize) .. " " .. tostring(s.AbsoluteWindowSize) .. " " .. rect(c), "100, 300 87, 100 0, 100 20, 20", "scrolling frame")
        s.CanvasPosition = Vector2.new(0, 50)
        expect(tostring(s.CanvasPosition) .. " " .. rect(c), "0, 50 0, 50 20, 20", "scrolled")

        layer = loose()
        box = frame(layer, S(0, 0, 0, 0)); box.AutomaticSize = Enum.AutomaticSize.XY
        frame(box, S(0, 30, 0, 40), P(0, 5, 0, 5))
        t = label(layer, "Hello there"); t.Size = S(0, 0, 0, 0); t.AutomaticSize = Enum.AutomaticSize.XY
        expect(rect(box) .. " / " .. rect(t), "10, 20 35, 45 / 0, 0 0, 0", "automatic size")

        layer = loose()
        Instance.new("UIScale", layer).Scale = 2
        f = frame(layer); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(layer) .. " / " .. rect(f) .. " / " .. rect(c), "0, 0 800, 600 / 20, 40 200, 100 / 30, 50 100, 50", "UIScale on the layer")

        layer = Instance.new("ScreenGui")
        f = frame(layer, S(1, 0, 1, 0), P(0, 0, 0, 0))
        expect(rect(layer) .. " " .. rect(f), "0, 0 800, 600 0, 0 800, 600", "a full frame")
        layer.IgnoreGuiInset = true
        expect(rect(layer) .. " " .. rect(f), "0, 0 800, 600 0, 0 800, 600", "whatever its insets")
        Instance.new("UIScale", layer).Scale = 0.5
        expect(rect(layer) .. " " .. rect(f), "0, 0 800, 600 0, 0 800, 600", "and its scale")
    "#);
}

#[test]
fn a_screengui_outside_the_datamodel_reads_the_screen_by_its_insets() {
    run(r#"
        local core = game:GetService("CoreGui")
        local sg = loose()
        local f = frame(sg)
        local g = frame(sg, S(0.5, 0, 0.5, 0), P(0, 0, 0, 0))
        local function all() return rect(sg) .. " " .. rect(f) .. " " .. rect(g) end
        expect(all(), "0, 0 800, 600 10, 20 100, 50 0, 0 400, 300", "before")
        sg.Parent = core
        expect(all(), "0, -58 1000, 600 10, -38 100, 50 0, -58 500, 300", "on screen")
        sg.Parent = nil
        expect(all(), "0, -58 1000, 600 10, 20 100, 50 0, 0 500, 300", "taken out")

        sg = loose(true); f = frame(sg); g = frame(sg, S(0.5, 0, 0.5, 0), P(0, 0, 0, 0))
        sg.Parent = core
        expect(all(), "0, 0 1000, 542 10, 20 100, 50 0, 0 500, 271", "inset layer on screen")
        sg.Parent = nil
        expect(all(), "0, 0 1000, 542 10, 78 100, 50 0, 58 500, 271", "inset layer taken out")

        sg = gui(); f = frame(sg); g = frame(sg, S(0.5, 0, 0.5, 0), P(0, 0, 0, 0))
        sg.Parent = game:GetService("ReplicatedStorage")
        expect(all(), "0, -58 1000, 600 10, -38 100, 50 0, -58 500, 300", "moved to storage")

        sg = gui(true); f = frame(sg)
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 10, 20 100, 50", "inset layer")
        sg:Destroy()
        local n = Instance.new("Frame")
        n.Size = S(0.5, 0, 0, 40); n.Position = P(0, 7, 0, 9); n.Parent = sg
        expect(rect(sg) .. " " .. rect(n), "0, 0 1000, 542 7, 67 500, 40", "a frame put in the destroyed layer")

        -- The box follows the insets out there too, and nothing has to have
        -- been laid out in the DataModel first.
        sg = gui(); f = frame(sg)
        settle()
        sg.Parent = nil
        expect(rect(sg) .. " " .. rect(f), "0, -58 1000, 600 10, 20 100, 50", "out")
        sg.IgnoreGuiInset = false
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 10, 78 100, 50", "insets changed outside")
        sg.Parent = core
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 10, 20 100, 50", "back in")

        sg = gui(); f = frame(sg)
        settle()
        f.Position = P(0, 50, 0, 60)
        sg.IgnoreGuiInset = false
        sg.Parent = nil
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 50, 118 100, 50", "changed just before leaving")

        sg = Instance.new("ScreenGui"); sg.IgnoreGuiInset = true
        sg.Parent = core
        sg.Parent = nil
        f = frame(sg, S(1, 0, 1, 0), P(0, 0, 0, 0))
        expect(rect(sg) .. " " .. rect(f), "0, -58 1000, 600 0, 0 1000, 600", "in and out with nothing read")

        sg = Instance.new("ScreenGui"); sg.Parent = game:GetService("ReplicatedStorage")
        f = frame(sg, S(0.5, 0, 0.5, 0), P(0, 10, 0, 20))
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 10, 20 500, 271", "in storage")
        sg.Parent = nil
        expect(rect(sg) .. " " .. rect(f), "0, 0 1000, 542 10, 78 500, 271", "out of storage")

        local d = Instance.new("Folder"); d.Parent = core
        sg = Instance.new("ScreenGui"); sg.IgnoreGuiInset = true; sg.Parent = d
        f = frame(sg, S(0.5, 0, 0.5, 0), P(0, 10, 0, 20))
        expect(rect(sg) .. " " .. rect(f), "0, -58 1000, 600 10, -38 500, 300", "in a folder")
        d.Parent = nil
        expect(rect(sg) .. " " .. rect(f), "0, -58 1000, 600 10, 20 500, 300", "the folder leaves")
    "#);
}

#[test]
fn a_destroyed_or_unparented_tree_lays_out_from_its_new_root() {
    run(r#"
        local sg = gui()
        local f = frame(sg)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        local u = Instance.new("UIScale", f); u.Scale = 2
        settle()
        expect(rect(f) .. " " .. rect(c), "10, -38 200, 100 20, -28 100, 50", "on screen")
        sg:Destroy()
        expect(rect(f) .. " " .. rect(c) .. " sg=" .. rect(sg), "10, 20 100, 50 5, 5 0, 0 sg=0, -58 1000, 600", "destroyed")

        sg = gui(); f = frame(sg); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        u = Instance.new("UIScale", f); u.Scale = 2
        settle()
        sg.Parent = nil
        expect(rect(f) .. " " .. rect(c) .. " sg=" .. rect(sg), "10, 20 200, 100 20, 30 100, 50 sg=0, -58 1000, 600", "layer unparented")

        sg = gui(); f = frame(sg); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        u = Instance.new("UIScale", f); u.Scale = 2
        settle()
        f.Parent = nil
        expect(rect(f) .. " " .. rect(c), "10, 20 200, 100 20, 30 100, 50", "frame unparented")

        sg = gui(); settle(); sg:Destroy()
        f = Instance.new("Frame"); f.Size = S(0, 100, 0, 50); f.Position = P(0, 10, 0, 20); f.Parent = sg
        u = Instance.new("UIScale", f); u.Scale = 2
        expect(rect(f), "10, 20 200, 100", "put in a destroyed layer")

        -- Each object of a destroyed tree stays where the tree had it.
        sg = gui()
        local p1 = frame(sg, S(0, 300, 0, 300), P(0, 100, 0, 100))
        f = frame(p1); f.AnchorPoint = Vector2.new(0.5, 0.5)
        c = frame(f, S(0.5, 10, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(p1) .. " " .. rect(f) .. " " .. rect(c), "100, 42 300, 300 60, 37 100, 50 65, 42 60, 25", "deep, on screen")
        sg:Destroy()
        expect(rect(p1) .. " " .. rect(f) .. " " .. rect(c), "100, 100 300, 300 -40, -5 100, 50 5, 5 10, 0", "deep, destroyed")

        -- Made and destroyed with no layout in between: never placed.
        f = frame(nil)
        f:Destroy()
        expect(rect(f), "0, 0 100, 50", "an orphan destroyed")
        sg = gui(); f = frame(sg); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        sg:Destroy()
        expect(rect(f) .. " " .. rect(c), "0, 0 100, 50 0, 0 0, 0", "destroyed before any layout")
    "#);
}

#[test]
fn a_guiobject_that_never_had_a_parent_sits_at_the_origin() {
    run(r#"
        local f = frame(nil)
        local u = Instance.new("UIScale", f); u.Scale = 2
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f) .. " / " .. rect(c), "0, 0 200, 100 / 10, 10 100, 50", "orphan with a scale")
        f = frame(nil, S(0.5, 10, 0.5, 20), P(0.5, 3, 0.5, 4)); f.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(f), "0, 0 10, 20", "only its offsets count")
        local t = label(nil); local inner = label(t)
        expect(tostring(t.TextBounds) .. " " .. rect(t) .. " / " .. tostring(inner.TextBounds) .. " " .. rect(inner), "0, 0 0, 0 200, 50 / 0, 0 0, 0 200, 50", "text")
        f = frame(nil, S(0, 200, 0, 200))
        local l = Instance.new("UIListLayout", f)
        local a = frame(f, S(0, 10, 0, 20)); local b = frame(f, S(0, 10, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 50 / 0, 0 10, 20 / 0, 20 10, 30", "list")
        local d = Instance.new("Folder")
        f = frame(d); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f) .. " / " .. rect(c), "0, 0 100, 50 / 5, 5 50, 25", "in a folder")

        -- Nothing written to it moves it; what it holds follows it.
        f = frame(nil)
        expect(rect(f), "0, 0 100, 50", "made")
        f.Position = P(0, 70, 0, 80)
        expect(rect(f), "0, 0 100, 50", "moved")
        f.Size = S(0, 40, 0, 20)
        expect(rect(f), "0, 0 40, 20", "resized")
        f = Instance.new("Frame"); f.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(f), "0, 0 0, 0", "anchored first")
        f.Size = S(0, 100, 0, 50)
        expect(rect(f), "0, 0 100, 50", "then sized")
        f.Position = P(0, 7, 0, 9); f.Size = S(0, 80, 0, 60)
        expect(rect(f), "0, 0 80, 60", "and again")
        f = frame(nil); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(c), "5, 5 50, 25", "a child")
        c.Position = P(0.5, 0, 0, 9)
        expect(rect(c), "50, 9 50, 25", "moves in it")
        f.Size = S(0, 60, 0, 30)
        expect(rect(c) .. " " .. rect(f), "30, 9 30, 15 0, 0 60, 30", "and is sized by it")

        -- Parented and unparented before any layout: as if it never was.
        local sg = gui()
        f = frame(sg); f.AnchorPoint = Vector2.new(0.5, 0.5)
        f.Parent = nil
        f.Position = P(0, 70, 0, 80); f.Size = S(0, 100, 0, 50)
        expect(rect(f), "0, 0 100, 50", "never laid out there")
        f.Size = S(0.5, 100, 0.5, 50)
        expect(rect(f), "0, 0 100, 50", "scale counts for nothing")
        f.Size = S(0, 100, 0, 51)
        expect(rect(f), "0, 0 100, 51", "resized")
        f = frame(sg); f.AnchorPoint = Vector2.new(0.5, 0.5)
        c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        f.Parent = nil
        expect(rect(f) .. " " .. rect(c), "0, 0 100, 50 5, 5 50, 25", "with a child")
        u = Instance.new("UIScale"); u.Scale = 2; u.Parent = f
        expect(rect(f) .. " " .. rect(c), "0, 0 200, 100 10, 10 100, 50", "scaled")
        u:Destroy()
        expect(rect(f) .. " " .. rect(c), "0, 0 100, 50 5, 5 50, 25", "scale gone")
    "#);
}

#[test]
fn a_guiobject_stays_where_its_last_layout_put_it() {
    run(r#"
        local sg = gui()
        local f = frame(sg); f.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(f), "-40, -63 100, 50", "on screen")
        f.Parent = nil
        expect(rect(f), "-40, -5 100, 50", "unparented")
        f.Position = P(0, 70, 0, 80)
        expect(rect(f), "-40, -5 100, 50", "Position does nothing now")
        f.Size = S(0, 40, 0, 20)
        expect(rect(f), "-10, 10 40, 20", "its anchor point stays put")
        f.AnchorPoint = Vector2.new(1, 1)
        expect(rect(f), "-10, 10 40, 20", "AnchorPoint does nothing now")
        f.Size = S(0, 60, 0, 30)
        expect(rect(f), "-20, 5 60, 30", "the old anchor still holds")

        f = frame(sg); f.AnchorPoint = Vector2.new(1, 1)
        expect(rect(f), "-90, -88 100, 50", "anchored at the far corner")
        f.Parent = nil
        expect(rect(f), "-90, -30 100, 50", "unparented")
        f.Size = S(0, 40, 0, 20)
        expect(rect(f), "-30, 0 40, 20", "resized")

        f = frame(sg); f.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(f), "-40, -63 100, 50", "again")
        f.Parent = nil
        local u = Instance.new("UIScale"); u.Scale = 2; u.Parent = f
        expect(rect(f), "-90, -30 200, 100", "its own UIScale")
        u.Scale = 3
        expect(rect(f), "-140, -55 300, 150", "larger")

        -- Unparented, moved, parented and unparented again with nothing
        -- read: no layout saw the new Position.
        f = frame(sg)
        expect(rect(f), "10, -38 100, 50", "plain")
        f.Parent = nil
        f.Position = P(0, 70, 0, 80)
        f.Parent = nil
        expect(rect(f), "10, 20 100, 50", "nil twice")
        f.Parent = sg
        f.Parent = nil
        expect(rect(f), "10, 20 100, 50", "in and out unseen")

        -- The point is where the layout had it in its parent.
        local p1 = frame(sg, S(0, 300, 0, 300), P(0, 100, 0, 100))
        f = frame(p1)
        expect(rect(f), "110, 62 100, 50", "in a frame")
        f.Parent = nil
        expect(rect(f), "10, 20 100, 50", "out of it")
        f.Parent = p1
        expect(rect(f), "110, 62 100, 50", "back")
        f = frame(p1, S(0.5, 10, 0.5, 20), P(0.5, 10, 0.5, 20))
        expect(rect(f), "260, 212 160, 170", "scale in its Position")
        f.Parent = nil
        expect(rect(f), "160, 170 10, 20", "the scale had been worked out")
        f.Size = S(0.5, 30, 0.5, 40)
        expect(rect(f), "160, 170 30, 40", "resized")

        local scaled = gui()
        Instance.new("UIScale", scaled).Scale = 2
        local s1 = frame(scaled, S(0, 300, 0, 300), P(0, 100, 0, 100))
        f = frame(s1)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(s1) .. " " .. rect(f) .. " " .. rect(c), "200, 142 600, 600 220, 182 200, 100 230, 192 100, 50", "under a UIScale")
        f.Parent = nil
        expect(rect(f) .. " " .. rect(c), "10, 20 100, 50 15, 25 50, 25", "a scale above the parent is not its measure")
        s1.Parent = nil
        expect(rect(s1), "200, 200 300, 300", "the parent's own scale is")

        local never = Instance.new("ScreenGui")
        local n1 = frame(never, S(0, 300, 0, 300), P(0, 100, 0, 100))
        f = frame(n1, S(0.5, 10, 0.5, 20), P(0.5, 10, 0.5, 20))
        expect(rect(f), "260, 270 160, 170", "in a layer outside the DataModel")
        f.Parent = nil
        expect(rect(f), "160, 170 10, 20", "the same out there")

        -- A list places an item by its corner, a grid a cell by its middle.
        local box = frame(sg, S(0, 200, 0, 200))
        Instance.new("UIListLayout", box)
        local a = frame(box, S(0, 10, 0, 20), P(0, 77, 0, 88))
        local b = frame(box, S(0, 10, 0, 30), P(0, 77, 0, 88))
        expect(rect(a) .. " " .. rect(b), "10, -38 10, 20 10, -18 10, 30", "in a list")
        b.Parent = nil
        expect(rect(b), "0, 20 10, 30", "an item leaves")
        b.Size = S(0, 20, 0, 40)
        expect(rect(b), "0, 20 20, 40", "and grows from its corner")
        box = frame(sg, S(0, 200, 0, 200))
        Instance.new("UIGridLayout", box).CellSize = S(0, 50, 0, 20)
        a = frame(box, nil, P(0, 77, 0, 88)); b = frame(box, nil, P(0, 77, 0, 88))
        expect(rect(a) .. " " .. rect(b), "10, -38 50, 20 65, -38 50, 20", "in a grid")
        b.Parent = nil
        expect(rect(b), "30, -15 100, 50", "a cell leaves, about its middle")

        -- A child of a frame that has no parent itself.
        f = frame(nil)
        c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        local g = frame(c, S(0, 8, 0, 8), P(0, 3, 0, 3))
        expect(rect(c) .. " " .. rect(g), "5, 5 50, 25 8, 8 8, 8", "under an orphan")
        c.Parent = nil
        expect(rect(c) .. " " .. rect(g), "5, 5 0, 0 8, 8 8, 8", "leaves it")
        c.Size = S(0.5, 30, 0.5, 40)
        expect(rect(c) .. " " .. rect(g), "5, 5 30, 40 8, 8 8, 8", "resized")
    "#);
}

#[test]
fn a_parent_that_is_no_gui_places_nothing() {
    run(r#"
        local sg = gui()
        local p1 = frame(sg, S(0, 300, 0, 300), P(0, 100, 0, 100))
        local m = Instance.new("Model"); m.Parent = p1
        local f = frame(m); f.AnchorPoint = Vector2.new(0.5, 0.5)
        local c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f) .. " " .. rect(c), "0, -58 100, 50 5, -53 50, 25", "made in a Model")
        f.Size = S(0, 40, 0, 20)
        expect(rect(f) .. " " .. rect(c), "0, -58 40, 20 5, -53 20, 10", "resized")
        f.Position = P(0, 70, 0, 80)
        expect(rect(f), "0, -58 40, 20", "moved")

        -- One that was laid out stays at that point, read from the topbar's
        -- foot while a ScreenGui holds it.
        f = frame(p1); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f), "110, 62 100, 50", "in the frame")
        m = Instance.new("Model"); m.Parent = sg
        f.Parent = m
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "into a Model")
        local m2 = Instance.new("Model"); m2.Parent = p1
        f.Parent = m2
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "into another")

        f = frame(sg); f.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(f), "-40, -63 100, 50", "anchored")
        f.Parent = m
        expect(rect(f), "-40, -63 100, 50", "into the Model")
        f.Size = S(0, 40, 0, 20)
        expect(rect(f), "-10, -48 40, 20", "resized about its anchor point")
        f.Position = P(0, 70, 0, 80)
        expect(rect(f), "-10, -48 40, 20", "moved")
        f.Size = S(0, 60, 0, 30)
        expect(rect(f), "-20, -53 60, 30", "resized again")

        -- A Folder outside any GUI, and one that leaves with what it holds.
        f = frame(p1); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f), "110, 62 100, 50", "in the frame")
        local d = Instance.new("Folder")
        f.Parent = d
        expect(rect(f) .. " " .. rect(c), "10, 20 100, 50 15, 25 50, 25", "into a loose Folder")
        d.Parent = sg
        expect(rect(f) .. " " .. rect(c), "10, -38 100, 50 15, -33 50, 25", "the Folder joins the ScreenGui")
        d = Instance.new("Folder"); d.Parent = p1
        f = frame(d); c = frame(f, S(0.5, 0, 0.5, 0), P(0, 5, 0, 5))
        expect(rect(f), "110, 62 100, 50", "in a Folder in the frame")
        d.Parent = nil
        expect(rect(f) .. " " .. rect(c), "10, 20 100, 50 15, 25 50, 25", "the Folder leaves")
        d.Parent = p1
        expect(rect(f) .. " " .. rect(c), "110, 62 100, 50 115, 67 50, 25", "and comes back")
    "#);
}

#[test]
fn padding_larger_than_its_frame_turns_the_content_inside_out() {
    run(r#"
        local sg = gui()
        local function padded(set)
            local f = frame(sg, S(0, 200, 0, 100))
            local p = Instance.new("UIPadding", f)
            set(p)
            return f, p
        end
        local f = padded(function(p) p.PaddingLeft = UDim.new(0, 300) end)
        expect(rect(frame(f, S(1, 0, 1, 0), P(0, 0, 0, 0))) .. " / " .. rect(frame(f, S(0, 10, 0, 10), P(0, 5, 0, 5))), "210, -38 100, 100 / 215, -33 10, 10", "left 300")
        f = padded(function(p) p.PaddingLeft = UDim.new(0.6, 0); p.PaddingRight = UDim.new(0.6, 0) end)
        expect(rect(frame(f, S(1, 0, 1, 0), P(0, 0, 0, 0))) .. " / " .. rect(frame(f, S(0, 10, 0, 10), P(0, 5, 0, 5))), "89.9999924, -38 40.0000153, 100 / 94.9999924, -33 10, 10", "both sides 0.6")
        local p
        f, p = padded(function(p) p.PaddingTop = UDim.new(0, 150) end)
        local a = frame(f, S(1, 0, 1, 0), P(0, 0, 0, 0))
        expect(rect(a), "10, 62 200, 50", "top 150")
        p.PaddingTop = UDim.new(0, 0); p.PaddingBottom = UDim.new(0, 150)
        expect(rect(a), "10, -88 200, 50", "bottom 150")
        p.PaddingBottom = UDim.new(0, 0); p.PaddingRight = UDim.new(0, 260)
        expect(rect(a), "-50, -38 60, 100", "right 260")

        f = padded(function(p) p.PaddingLeft = UDim.new(0, 300); p.PaddingTop = UDim.new(0, 130) end)
        a = frame(f, S(0.5, 0, 0.5, 0), P(1, 0, 1, 0))
        local b = frame(f, S(0, 10, 0, 10), P(0.5, 0, 0.5, 0)); b.AnchorPoint = Vector2.new(0.5, 0.5)
        expect(rect(a) .. " / " .. rect(b), "310, 92 50, 15 / 255, 72 10, 10", "scale inside it")

        f = padded(function(p) p.PaddingLeft = UDim.new(0, 300) end)
        local l = Instance.new("UIListLayout", f)
        a = frame(f, S(0, 10, 0, 20)); b = frame(f, S(1, 0, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "100, 50 / 210, -38 10, 20 / 210, -18 100, 30", "a list in it")
        l.HorizontalAlignment = Enum.HorizontalAlignment.Right
        expect(rect(a) .. " / " .. rect(b), "300, -38 10, 20 / 210, -18 100, 30", "aligned right")
        l.HorizontalAlignment = Enum.HorizontalAlignment.Center
        expect(rect(a) .. " / " .. rect(b), "255, -38 10, 20 / 210, -18 100, 30", "centred")
    "#);
}

#[test]
fn content_size_is_what_the_items_take() {
    run(r#"
        local sg = gui()
        local function padded(w, h)
            local f = frame(sg, S(0, w or 200, 0, h or 200))
            local p = Instance.new("UIPadding", f)
            p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
            return f
        end
        -- Not the container's padding.
        local f = padded()
        local l = Instance.new("UIListLayout", f)
        local a = frame(f, S(0, 10, 0, 20)); local b = frame(f, S(0, 10, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 50 / 20, -31 10, 20 / 20, -11 10, 30", "padded list")
        f = padded()
        local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20)
        a = frame(f); b = frame(f)
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b), "105, 20 2, 1 / 20, -31 50, 20 / 75, -31 50, 20", "padded grid")
        f = padded()
        local pl = Instance.new("UIPageLayout", f)
        a = frame(f, S(0, 50, 0, 20)); b = frame(f, S(0, 60, 0, 30))
        expect(tostring(pl.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "380, 193 / 20, -31 50, 20 / 210, -31 60, 30", "pages take the container each")

        -- Not where the alignment puts the items, nor the room a flex mode
        -- spreads between them.
        f = frame(sg, S(0, 200, 0, 200))
        l = Instance.new("UIListLayout", f); l.Padding = UDim.new(0, 4)
        l.HorizontalAlignment = Enum.HorizontalAlignment.Center; l.VerticalAlignment = Enum.VerticalAlignment.Bottom
        a = frame(f, S(0, 10, 0, 20)); b = frame(f, S(0, 40, 0, 30))
        local function list() return tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) end
        expect(list(), "40, 54 / 105, 108 10, 20 / 90, 132 40, 30", "aligned")
        l.FillDirection = Enum.FillDirection.Horizontal
        expect(list(), "54, 30 / 83, 142 10, 20 / 97, 132 40, 30", "across")
        l.HorizontalFlex = Enum.UIFlexAlignment.SpaceEvenly
        expect(list(), "54, 30 / 60, 142 10, 20 / 120, 132 40, 30", "spread evenly")
        l.HorizontalFlex = Enum.UIFlexAlignment.Fill
        expect(list(), "200, 30 / 10, 142 83, 20 / 97, 132 113, 30", "filled")

        f = frame(sg, S(0, 200, 0, 200))
        g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20)
        g.HorizontalAlignment = Enum.HorizontalAlignment.Center; g.VerticalAlignment = Enum.VerticalAlignment.Bottom
        a = frame(f); frame(f); frame(f); local d = frame(f)
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(d), "160, 45 3, 2 / 30, 117 50, 20 / 30, 142 50, 20", "aligned grid")
        g.StartCorner = Enum.StartCorner.BottomRight
        expect(tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(d), "160, 45 / 140, 142 50, 20 / 140, 117 50, 20", "from the other corner")

        f = frame(sg, S(0, 100, 0, 200))
        l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal; l.Wraps = true; l.Padding = UDim.new(0, 4)
        a = frame(f, S(0, 40, 0, 20)); b = frame(f, S(0, 40, 0, 30)); local c = frame(f, S(0, 40, 0, 10))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(c), "84, 44 / 10, -38 40, 20 / 54, -38 40, 30 / 10, -4 40, 10", "wrapped")

        -- AnchorPoint does nothing in a list or a grid.
        f = frame(sg, S(0, 200, 0, 200))
        l = Instance.new("UIListLayout", f)
        a = frame(f, S(0, 10, 0, 20)); a.AnchorPoint = Vector2.new(0.5, 0.5)
        b = frame(f, S(0, 10, 0, 30)); b.AnchorPoint = Vector2.new(1, 1)
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 50 / 10, -38 10, 20 / 10, -18 10, 30", "anchors in a list")
        f = frame(sg, S(0, 200, 0, 200))
        g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20)
        a = frame(f); a.AnchorPoint = Vector2.new(0.5, 0.5)
        b = frame(f); b.AnchorPoint = Vector2.new(1, 1)
        expect(tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "105, 20 / 10, -38 50, 20 / 65, -38 50, 20", "anchors in a grid")

        -- A scrolling list: the canvas adds the padding back.
        local s = Instance.new("ScrollingFrame")
        s.Size = S(0, 200, 0, 100); s.Position = P(0, 10, 0, 20); s.CanvasSize = S(0, 0, 0, 400); s.Parent = sg
        local p = Instance.new("UIPadding", s); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
        l = Instance.new("UIListLayout", s)
        a = frame(s, S(1, 0, 0, 20)); b = frame(s, S(0, 10, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " " .. tostring(s.AbsoluteCanvasSize) .. " " .. tostring(s.AbsoluteWindowSize) .. " / " .. rect(a) .. " / " .. rect(b), "190, 50 200, 400 187, 100 / 20, -31 190, 20 / 20, -11 10, 30", "scrolling")
        s = Instance.new("ScrollingFrame")
        s.Size = S(0, 200, 0, 100); s.Position = P(0, 10, 0, 20); s.CanvasSize = S(0, 0, 0, 0)
        s.AutomaticCanvasSize = Enum.AutomaticSize.Y; s.Parent = sg
        p = Instance.new("UIPadding", s); p.PaddingTop = UDim.new(0, 7); p.PaddingBottom = UDim.new(0, 9)
        l = Instance.new("UIListLayout", s)
        a = frame(s, S(1, 0, 0, 120)); b = frame(s, S(0, 10, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " " .. tostring(s.AbsoluteCanvasSize) .. " " .. tostring(s.AbsoluteWindowSize) .. " / " .. rect(a) .. " / " .. rect(b), "200, 150 200, 166 187, 100 / 10, -31 200, 120 / 10, 89 10, 30", "automatic canvas")

        f = frame(sg, S(0, 0, 0, 0)); f.AutomaticSize = Enum.AutomaticSize.XY
        p = Instance.new("UIPadding", f)
        p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7); p.PaddingRight = UDim.new(0, 3); p.PaddingBottom = UDim.new(0, 2)
        l = Instance.new("UIListLayout", f)
        a = frame(f, S(0, 10, 0, 20)); b = frame(f, S(0, 40, 0, 30))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(f) .. " / " .. rect(a) .. " / " .. rect(b), "40, 50 / 10, -38 53, 59 / 20, -31 10, 20 / 20, -11 40, 30", "an automatic frame adds it too")
    "#);
}

#[test]
fn text_fits_stays_what_it_last_was_outside_the_datamodel() {
    run(r#"
        local core = game:GetService("CoreGui")
        local sg = gui()
        local t = label(sg)
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "26, 14 true", "on screen")
        sg.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "0, 0 true", "its layer left")
        t.Text = "Hello there world"
        expect(t.TextBounds, "0, 0", "new text is not measured")
        t.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "0, 0 true", "unparented")

        -- Never laid out in the DataModel: false.
        sg = gui(); t = label(sg)
        sg.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "0, 0 false", "left before any layout")
        -- Laid out there by a frame, never read.
        sg = gui(); t = label(sg)
        settle()
        sg.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "0, 0 true", "left after a frame")
        t.Size = S(0, 5, 0, 5)
        expect(t.TextFits, "true", "a Size out there changes nothing")
        sg.Parent = core
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits), "26, 14 false", "back in, too small")
        sg.Parent = nil
        expect(t.TextFits, "false", "and out again")

        sg = gui(); t = label(sg)
        expect(t.TextFits, "true", "read")
        t.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits) .. " " .. rect(t), "0, 0 true 0, 0 200, 50", "the label alone leaves")
        t.Size = S(0, 5, 0, 5)
        expect(tostring(t.TextFits) .. " " .. rect(t), "true 0, 0 5, 5", "resized")

        -- A ScreenGui in storage measures text; out of it, none.
        sg = Instance.new("ScreenGui"); sg.Parent = game:GetService("ReplicatedStorage")
        t = label(sg)
        expect(tostring(t.TextBounds) .. " " .. tostring(t.TextFits) .. " " .. rect(t) .. " " .. rect(sg), "26, 14 true 0, 0 200, 50 0, 0 1000, 542", "in storage")
        sg.Parent = nil
        expect(tostring(t.TextBounds) .. " " .. rect(t) .. " " .. rect(sg), "0, 0 0, 58 200, 50 0, 0 1000, 542", "out of storage")
    "#);
}
