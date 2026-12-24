//! Layout rules a real 0.751 client follows where Rove used to raise or
//! arrange differently: which of several layouts in one container arranges,
//! SortOrder Custom, and how a UIGridLayout sizes, spans and packs its
//! items. Every expected value was read on a real client in a 1000x600
//! window on 24 Dec 2026 (probes gui6, gui8 and gui9, kept in `~/rove-gt`).
//! Frames are 100x50 at 10, 20 unless a size is given, in an IgnoreGuiInset
//! ScreenGui, so a 200x200 container reads 10, -38.

use super::gui_layout_memory_tests::run;

const GRID: &str = r#"
    V = Vector2.new
    sg = gui()
    -- A 200x200 container with a grid of 50x20 cells (padding 5).
    function grid(w, h, set)
        local f = frame(sg, S(0, w or 200, 0, h or 200))
        local g = Instance.new("UIGridLayout"); g.CellSize = S(0, 50, 0, 20)
        if set then set(g) end
        g.Parent = f
        return f, g
    end
    function cell(f, name, min, max)
        local x = frame(f); x.Name = name
        if min or max then
            local c = Instance.new("UISizeConstraint")
            if max then c.MaxSize = max end
            if min then c.MinSize = min end
            c.Parent = x
        end
        return x
    end
    -- Three cells a, b, d; a takes the constraint.
    function span(want, min, max, set, w, h)
        local f, g = grid(w, h, set)
        local a = cell(f, "a", min, max); local b = cell(f, "b"); local d = cell(f, "d")
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " " .. tostring(g.AbsoluteCellSize)
            .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d), want, want)
        f:Destroy()
    end
    -- The names of `items` in the order they are laid out.
    function order(items)
        local list = table.clone(items)
        table.sort(list, function(p, q)
            local a, b = p.AbsolutePosition, q.AbsolutePosition
            if a.Y ~= b.Y then return a.Y < b.Y end
            return a.X < b.X
        end)
        local names = {}
        for i, x in ipairs(list) do names[i] = x.Name end
        return table.concat(names, "")
    end
    -- Items named b, a, c with LayoutOrder 3, 2, 1, made in that order.
    function named(f, sizes)
        local items = {}
        for i, n in ipairs({ "b", "a", "c" }) do
            local x = frame(f, sizes and S(0, 10, 0, 10 * i) or nil); x.Name = n; x.LayoutOrder = 4 - i; items[i] = x
        end
        return items
    end
"#;

fn grid(source: &str) {
    run(&format!("{GRID}\n{source}"));
}

#[test]
fn only_the_first_layout_in_a_container_arranges() {
    run(r#"
        local sg = gui()
        local function two(first, second)
            local f = frame(sg, S(0, 200, 0, 200))
            local a = Instance.new(first, f); local b = Instance.new(second, f)
            for _, l in ipairs({ a, b }) do if l:IsA("UIGridLayout") then l.CellSize = S(0, 50, 0, 20) end end
            return f, a, b, frame(f, S(0, 10, 0, 30)), frame(f, S(0, 10, 0, 30))
        end
        local f, l, g, a, b = two("UIListLayout", "UIGridLayout")
        expect(tostring(l.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteContentSize), "10, 60 0, 0", "list before grid")
        expect(rect(a) .. " / " .. rect(b), "10, -38 10, 30 / 10, -8 10, 30", "the list arranges")
        l:Destroy()
        expect(tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "105, 20 / 10, -38 50, 20 / 65, -38 50, 20", "the grid once the list is gone")

        f, g, l, a, b = two("UIGridLayout", "UIListLayout")
        expect(tostring(l.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteContentSize), "0, 0 105, 20", "grid before list")
        expect(rect(a) .. " / " .. rect(b), "10, -38 50, 20 / 65, -38 50, 20", "the grid arranges")
        g:Destroy()
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 60 / 10, -38 10, 30 / 10, -8 10, 30", "the list once the grid is gone")

        local l1, l2
        f, l1, l2, a, b = two("UIListLayout", "UIListLayout")
        l1.Padding = UDim.new(0, 4); l2.FillDirection = Enum.FillDirection.Horizontal; l2.Padding = UDim.new(0, 9)
        expect(tostring(l1.AbsoluteContentSize) .. " " .. tostring(l2.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b),
            "10, 64 0, 0 / 10, -38 10, 30 / 10, -4 10, 30", "two lists")

        -- A UIPageLayout that arranges nothing still reads its container
        -- across its pages.
        local p
        f, l, p, a, b = two("UIListLayout", "UIPageLayout")
        expect(tostring(l.AbsoluteContentSize) .. " " .. tostring(p.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b),
            "10, 60 0, 200 / 10, -38 10, 30 / 10, -8 10, 30", "list before page")
    "#);
}

#[test]
fn a_grid_that_arranges_nothing_has_no_cells() {
    run(r#"
        local sg = gui()
        local f = frame(sg, S(0, 200, 0, 200))
        local l = Instance.new("UIListLayout", f)
        local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20)
        local p = Instance.new("UIPageLayout", f); local t = Instance.new("UITableLayout", f)
        local a = frame(f, S(0, 10, 0, 30)); local b = frame(f, S(0, 10, 0, 30))
        local function all()
            return "list " .. tostring(l.AbsoluteContentSize) .. " grid " .. tostring(g.AbsoluteContentSize) .. " cells " .. tostring(g.AbsoluteCellCount)
                .. " " .. tostring(g.AbsoluteCellSize) .. " page " .. tostring(p.AbsoluteContentSize) .. " table " .. tostring(t.AbsoluteContentSize)
                .. " a " .. rect(a) .. " b " .. rect(b)
        end
        expect(all(), "list 10, 60 grid 0, 0 cells 0, 0 50, 20 page 0, 200 table 0, 0 a 10, -38 10, 30 b 10, -8 10, 30", "four layouts")
        l.Parent = nil
        expect(all(), "list 0, 0 grid 105, 20 cells 2, 1 50, 20 page 0, 200 table 0, 0 a 10, -38 50, 20 b 65, -38 50, 20", "the list out")
    "#);
}

#[test]
fn a_page_layout_with_no_pages_reads_its_container_across() {
    run(r#"
        local sg = gui()
        local f = frame(sg, S(0, 200, 0, 120))
        local function content(class, set)
            local l = Instance.new(class); if set then set(l) end
            l.Parent = f
            local s = tostring(l.AbsoluteContentSize)
            l:Destroy()
            return s
        end
        expect(content("UIPageLayout"), "0, 120", "page")
        expect(content("UIPageLayout", function(l) l.FillDirection = Enum.FillDirection.Vertical end), "200, 0", "pages running down")
        expect(content("UIPageLayout", function(l) l.Padding = UDim.new(0, 9) end), "0, 120", "page with padding")
        expect(content("UIListLayout"), "0, 0", "list")
        expect(content("UIGridLayout"), "0, 0", "grid")
        expect(content("UITableLayout"), "0, 0", "table")
        local p = Instance.new("UIPadding", f); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
        expect(content("UIPageLayout"), "0, 113", "page in a padded frame")
    "#);
}

#[test]
fn a_layer_takes_a_layout_and_padding_like_a_frame() {
    run(r#"
        local g = gui()
        local l = Instance.new("UIListLayout", g)
        local p = Instance.new("UIPadding", g); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
        local a = frame(g, S(0, 10, 0, 20), P(0, 3, 0, 4)); local b = frame(g, S(0, 10, 0, 30), P(0, 3, 0, 4)); local c = frame(g, S(1, 0, 1, 0), P(0, 0, 0, 0))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(c),
            "990, 643 / 10, -51 10, 20 / 10, -31 10, 30 / 10, -1 990, 593", "list and padding in a ScreenGui")
    "#);
}

#[test]
fn a_layout_in_a_folder_arranges_the_folders_objects() {
    run(r#"
        local sg = gui()
        local f = frame(sg, S(0, 200, 0, 200)); local d = Instance.new("Folder", f)
        local l = Instance.new("UIListLayout", d)
        local a = frame(d, S(0, 10, 0, 20), P(0, 3, 0, 4)); local b = frame(d, S(0, 10, 0, 30), P(0, 3, 0, 4))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "10, 50 / 10, -38 10, 20 / 10, -18 10, 30", "list in the folder")
        l.Parent = f
        local c = frame(f, S(0, 10, 0, 40), P(0, 3, 0, 4))
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(c),
            "10, 40 / 13, -34 10, 20 / 13, -34 10, 30 / 10, -38 10, 40", "list in the frame")
    "#);
}

#[test]
fn sort_order_custom_keeps_the_order_the_layout_had() {
    grid(r#"
        local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local items = named(f, true)
        expect(order(items), "abc", "by name")
        l.SortOrder = Enum.SortOrder.LayoutOrder; expect(order(items), "cab", "by LayoutOrder")
        l.SortOrder = Enum.SortOrder.Custom; expect(order(items), "cab", "custom keeps it")
        local z = frame(f, S(0, 10, 0, 5)); z.Name = "0"; z.LayoutOrder = 0; table.insert(items, z)
        expect(order(items), "cab0", "a new item goes last")
        local y = frame(f, S(0, 10, 0, 5)); y.Name = "z"; y.LayoutOrder = -5; table.insert(items, y)
        expect(order(items), "cab0z", "whatever its LayoutOrder")
        items[1].Name = "y"; expect(order(items), "cay0z", "a rename moves nothing")
        items[2].LayoutOrder = 99; expect(order(items), "cy0za", "a LayoutOrder write moves the item last")
        f:Destroy()

        -- Custom before any item: the order they came in.
        f = frame(sg, S(0, 200, 0, 200)); l = Instance.new("UIListLayout"); l.SortOrder = Enum.SortOrder.Custom; l.Parent = f
        items = named(f, true)
        expect(order(items), "bac", "custom from the start")
        l.SortOrder = Enum.SortOrder.LayoutOrder; expect(order(items), "cab", "then by LayoutOrder")
        l.SortOrder = Enum.SortOrder.Custom; expect(order(items), "cab", "custom again keeps that")
        l.SortOrder = Enum.SortOrder.Name; expect(order(items), "abc", "then by name")
        f:Destroy()

        f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); items = named(f)
        expect(order(items), "abc", "grid by name")
        g.SortOrder = Enum.SortOrder.LayoutOrder; expect(order(items), "cab", "grid by LayoutOrder")
        g.SortOrder = Enum.SortOrder.Custom; expect(order(items), "cab", "grid custom")
        f:Destroy()

        f = frame(sg, S(0, 200, 0, 200)); local p = Instance.new("UIPageLayout", f); items = named(f)
        expect(order(items), "abc", "pages by name")
        p.SortOrder = Enum.SortOrder.LayoutOrder; expect(order(items), "cab", "pages by LayoutOrder")
        p.SortOrder = Enum.SortOrder.Custom; expect(order(items), "cab", "pages custom")
    "#);
}

#[test]
fn a_grid_item_spans_the_cells_its_minimum_size_needs() {
    grid(r#"
        span("160, 45 3, 2 50, 20 / 32.5, -30.5 60, 30 / 120, -38 50, 20 / 120, -13 50, 20", V(60, 30))
        span("160, 45 3, 2 50, 20 / 30, -38 120, 20 / 10, -13 50, 20 / 65, -13 50, 20", V(120, 20))
        span("160, 20 3, 1 50, 20 / 10, -38 50, 20 / 65, -38 50, 20 / 120, -38 50, 20", V(20, 0))
        span("160, 45 3, 2 50, 20 / 35, -30.5 0, 30 / 65, -38 50, 20 / 120, -38 50, 20", V(0, 30))
        span("160, 20 3, 1 50, 20 / 10, -38 50, 20 / 65, -38 50, 20 / 120, -38 50, 20", V(50, 20))
        span("160, 45 3, 2 50, 20 / 37, -38 51, 20 / 120, -38 50, 20 / 10, -13 50, 20", V(51, 20))
        span("160, 45 3, 2 50, 20 / 10, -38 105, 20 / 120, -38 50, 20 / 10, -13 50, 20", V(105, 20))
        span("160, 45 3, 2 50, 20 / 37, -38 106, 20 / 10, -13 50, 20 / 65, -13 50, 20", V(106, 20))
        span("160, 45 3, 2 50, 20 / 35, -30.5 0, 30 / 65, -38 50, 20 / 120, -38 50, 20", V(0, 30), V(30, math.huge))
        -- No span: the cell clamped to the constraint, in the cell's middle.
        span("160, 20 3, 1 50, 20 / 20, -33 30, 10 / 65, -38 50, 20 / 120, -38 50, 20", nil, V(30, 10))
        span("160, 20 3, 1 50, 20 / 10, -38 50, 20 / 65, -38 50, 20 / 120, -38 50, 20", nil, V(80, 40))
    "#);
}

#[test]
fn a_spanning_grid_item_follows_direction_corner_and_alignment() {
    grid(r#"
        span("105, 95 2, 4 50, 20 / 32.5, -30.5 60, 30 / 10, 12 50, 20 / 10, 37 50, 20", V(60, 30), nil,
            function(g) g.FillDirection = Enum.FillDirection.Vertical end)
        span("160, 45 3, 2 50, 20 / 30, -28 120, 0 / 10, -13 50, 20 / 65, -13 50, 20", V(120, 0), nil,
            function(g) g.FillDirectionMaxCells = 2 end)
        span("160, 45 3, 2 50, 20 / 140, -3 120, 0 / 120, -38 50, 20 / 65, -38 50, 20", V(120, 0), nil,
            function(g) g.StartCorner = Enum.StartCorner.BottomRight end)
        span("160, 45 3, 2 50, 20 / 50, 49.5 120, 0 / 30, 64.5 50, 20 / 85, 64.5 50, 20", V(120, 0), nil,
            function(g) g.HorizontalAlignment = Enum.HorizontalAlignment.Center; g.VerticalAlignment = Enum.VerticalAlignment.Center end)
        -- Wider than the container: it still gets its cells.
        span("545, 45 10, 2 50, 20 / 32.5, -28 500, 0 / 10, -13 50, 20 / 65, -13 50, 20", V(500, 0))
        span("160, 120 3, 5 50, 20 / 30, -28 120, 50 / 10, 37 50, 20 / 10, 62 50, 20", V(120, 50), nil, nil, 100, 200)
        local f = frame(sg, S(0, 100, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20)
        local a = cell(f, "a", V(300, 0)); local b = cell(f, "b")
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b),
            "325, 45 6, 2 / 22.5, -28 300, 0 / 10, -13 50, 20", "a 300 wide minimum in a 100 wide grid")
    "#);
}

#[test]
fn a_grid_packs_along_the_line_past_cells_a_span_covers() {
    grid(r#"
        local f, g = grid()
        local a = cell(f, "a"); local b = cell(f, "b", V(120, 0)); local d = cell(f, "d"); local e = cell(f, "e")
        local h = cell(f, "h", V(60, 30)); local k = cell(f, "k")
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d)
            .. " / " .. rect(e) .. " / " .. rect(h) .. " / " .. rect(k),
            "160, 120 3, 5 / 10, -38 50, 20 / 30, -3 120, 0 / 10, 12 50, 20 / 65, 12 50, 20 / 32.5, 44.5 60, 30 / 120, 37 50, 20", "spans after plain cells")
    "#);
}

#[test]
fn a_grid_item_is_centred_in_its_cells_whatever_its_anchor() {
    grid(r#"
        local f, g = grid()
        -- An aspect constraint: no span, and the UISizeConstraint does nothing.
        local a = cell(f, "a", V(120, 0)); Instance.new("UIAspectRatioConstraint", a).AspectRatio = 1
        local b = cell(f, "b"); Instance.new("UIAspectRatioConstraint", b).AspectRatio = 5
        local d = cell(f, "d"); Instance.new("UIScale", d).Scale = 0.5; d.AnchorPoint = V(1, 1)
        expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d),
            "160, 20 3, 1 / 25, -38 20, 20 / 65, -33 50, 10 / 132.5, -33 25, 10", "aspect, scale and anchor")
        f:Destroy()
        f, g = grid()
        local x = cell(f, "x"); Instance.new("UIScale", x).Scale = 2; local y = cell(f, "y")
        expect(tostring(g.AbsoluteContentSize) .. " / " .. rect(x) .. " / " .. rect(y), "105, 20 / -15, -48 100, 40 / 65, -38 50, 20", "a scaled cell")
        f:Destroy()
        -- A list sizes by the constraint and keeps the item's corner.
        f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f)
        a = frame(f, S(0, 10, 0, 20)); a.Name = "a"; local c = Instance.new("UISizeConstraint", a); c.MinSize = V(120, 0)
        b = frame(f, S(0, 300, 0, 30)); b.Name = "b"; c = Instance.new("UISizeConstraint", b); c.MaxSize = V(150, 10)
        expect(tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b), "150, 30 / 10, -38 120, 20 / 10, -18 150, 10", "list constraints")
    "#);
}

#[test]
fn odd_grid_cells_lay_out_as_the_engine_does() {
    grid(r#"
        local function with(want, cellSize, padding)
            local f, g = grid(nil, nil, function(g) g.CellSize = cellSize; if padding then g.CellPadding = padding end end)
            local a = cell(f, "a"); local b = cell(f, "b"); local d = cell(f, "d")
            expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " " .. tostring(g.AbsoluteCellSize)
                .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d), want, want)
            f:Destroy()
        end
        -- A cell side that is zero, negative or infinite is one pixel.
        with("13, 1 3, 1 1, 1 / 10, -38 1, 1 / 16, -38 1, 1 / 22, -38 1, 1", S(0, 0, 0, 0))
        with("13, 20 3, 1 1, 20 / 10, -38 1, 20 / 16, -38 1, 20 / 22, -38 1, 20", S(0, -10, 0, 20))
        with("13, 20 3, 1 1, 20 / 10, -38 1, 20 / 16, -38 1, 20 / 22, -38 1, 20", S(math.huge, 0, 0, 20))
        -- Cell and padding that take nothing or less along the line: one
        -- cell a line; exactly nothing, and the grid has no cells at all.
        with("50, 60 1, 3 50, 20 / 10, -38 50, 20 / 10, -18 50, 20 / 10, 2 50, 20", S(0, 50, 0, 20), S(0, -60, 0, 0))
        with("0, 0 0, 0 0, 0 / 10, -38 50, 20 / 10, -38 50, 20 / 10, -38 50, 20", S(0, 50, 0, 20), S(0, -50, 0, -20))
        with("5000, 70 1, 3 5000, 20 / 10, -38 5000, 20 / 10, -13 5000, 20 / 10, 12 5000, 20", S(0, 5000, 0, 20))
        with("100, 160 1, 3 100, 50 / 10, -38 100, 50 / 10, 17 100, 50 / 10, 72 100, 50", S(0.5, 0, 0.25, 0))
        -- Cells are 32-bit floats, placed by their middles from the screen's
        -- corner.
        with("120.000008, 370.000031 1, 3 120.000008, 120.000008 / 9.99999619, -38.0000038 120.000008, 120.000008"
            .. " / 9.99999619, 87.0000153 120.000008, 120.000008 / 9.99999619, 212.000031 120.000008, 120.000008", S(0.6, 0, 0.6, 0))
    "#);
}

#[test]
fn fill_direction_max_cells_caps_a_line_and_refuses_negatives() {
    grid(r#"
        local function with(n, ok, reads, want)
            local f, g = grid()
            local wrote = pcall(function() g.FillDirectionMaxCells = n end)
            local a = cell(f, "a"); local b = cell(f, "b"); local d = cell(f, "d")
            expect(tostring(wrote) .. " " .. tostring(g.FillDirectionMaxCells), tostring(ok) .. " " .. reads, "write of " .. n)
            expect(tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. tostring(a.AbsolutePosition)
                .. " / " .. tostring(b.AbsolutePosition) .. " / " .. tostring(d.AbsolutePosition), want, "cells with " .. n)
            f:Destroy()
        end
        with(-1, false, "0", "160, 20 3, 1 / 10, -38 / 65, -38 / 120, -38")
        with(0, true, "0", "160, 20 3, 1 / 10, -38 / 65, -38 / 120, -38")
        with(1, true, "1", "50, 70 1, 3 / 10, -38 / 10, -13 / 10, 12")
        with(2, true, "2", "105, 45 2, 2 / 10, -38 / 65, -38 / 10, -13")
        with(1e9, true, "1000000000", "160, 20 3, 1 / 10, -38 / 65, -38 / 120, -38")
    "#);
}
