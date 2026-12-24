-- Real-client probe: layouts Rove refuses (TextScaled with AutomaticSize, two layouts in one
-- container, SortOrder.Custom, a size constraint in a grid). No :Connect, no HttpGet, no endless yields.
local NAME = "gui6.txt"
local out = {}
local function emit(s)
	table.insert(out, s)
	pcall(writefile, NAME, table.concat(out, "\n"))
end
local function try(name, f)
	local ok, a, b = pcall(f)
	emit(name .. "=" .. tostring(ok) .. " " .. tostring(a) .. (b ~= nil and (" | " .. tostring(b)) or ""))
end
local hui
do
	local ok, h = pcall(function() return gethui() end)
	if ok and typeof(h) == "Instance" then hui = h else hui = game:GetService("CoreGui") end
end
local function gui(inset)
	local sg = Instance.new("ScreenGui"); sg.ResetOnSpawn = false; sg.IgnoreGuiInset = not inset; sg.Parent = hui
	return sg
end
local function frame(parent, size, pos)
	local f = Instance.new("Frame"); f.Size = size or UDim2.new(0, 100, 0, 50); f.Position = pos or UDim2.new(0, 10, 0, 20); f.Parent = parent
	return f
end
local S, P = UDim2.new, UDim2.new
local function label(parent, size, auto, text, class)
	local t = Instance.new(class or "TextLabel"); t.Size = size or S(0, 200, 0, 50); t.Text = text or "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans
	t.TextScaled = true; t.AutomaticSize = auto or Enum.AutomaticSize.None; t.Parent = parent
	return t
end
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function text(t) return rect(t) .. " b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits) .. " ts=" .. tostring(t.TextSize) end
local A = Enum.AutomaticSize
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
try("T1.scaledPlain", function() local sg = gui(); local s = text(label(sg)); sg:Destroy(); return s end)
try("T2.scaledAutoXY", function() local sg = gui(); local s = text(label(sg, nil, A.XY)); sg:Destroy(); return s end)
try("T3.scaledAutoX", function() local sg = gui(); local s = text(label(sg, nil, A.X)); sg:Destroy(); return s end)
try("T4.scaledAutoY", function() local sg = gui(); local s = text(label(sg, nil, A.Y)); sg:Destroy(); return s end)
try("T5.zeroAutoXY", function() local sg = gui(); local s = text(label(sg, S(0, 0, 0, 0), A.XY)); sg:Destroy(); return s end)
try("T6.widthAutoY", function() local sg = gui(); local s = text(label(sg, S(0, 200, 0, 0), A.Y)) .. " / " .. text(label(sg, S(0, 200, 0, 0), A.Y, "Hello there this is a longer line of text for the label")); sg:Destroy(); return s end)
try("T7.maxTextSize", function() local sg = gui(); local t = label(sg, nil, A.XY); local c = Instance.new("UITextSizeConstraint", t); c.MaxTextSize = 20; local s = text(t); c.MinTextSize = 18; c.MaxTextSize = 18; s = s .. " / " .. text(t); sg:Destroy(); return s end)
try("T8.button", function() local sg = gui(); local s = text(label(sg, nil, A.XY, nil, "TextButton")) .. " / " .. text(label(sg, S(0, 0, 0, 30), A.X, nil, "TextButton")); sg:Destroy(); return s end)
try("T9.inList", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local a = label(f, S(1, 0, 0, 30), A.Y); local b = label(f, S(0, 0, 0, 30), A.X); local c = frame(f, S(0, 10, 0, 20)); local s = tostring(l.AbsoluteContentSize) .. " / " .. text(a) .. " / " .. text(b) .. " / " .. rect(c); sg:Destroy(); return s end)
try("T10.wrapped", function() local sg = gui(); local t = label(sg, S(0, 60, 0, 50), A.XY, "Hello world this wraps"); t.TextWrapped = true; local s = text(t); local u = label(sg, S(0, 60, 0, 50), A.Y, "Hello world this wraps"); u.TextWrapped = true; s = s .. " / " .. text(u); sg:Destroy(); return s end)
try("T11.notScaledAuto", function() local sg = gui(); local t = label(sg, nil, A.XY); t.TextScaled = false; local s = text(t); t.TextScaled = true; s = s .. " / " .. text(t); t.AutomaticSize = A.None; s = s .. " / " .. text(t); sg:Destroy(); return s end)
try("T12.autoFrameWithScaledLabel", function() local sg = gui(); local f = frame(sg, S(0, 0, 0, 0)); f.AutomaticSize = A.XY; local t = label(f, S(0, 80, 0, 20), A.XY); local s = rect(f) .. " / " .. text(t); sg:Destroy(); return s end)
-- two layouts in one container
try("M1.listThenGrid", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local a = frame(f, S(0, 10, 0, 30)); local b = frame(f, S(0, 10, 0, 30)); local s = tostring(l.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); l:Destroy(); s = s .. " // " .. tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("M2.gridThenList", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local l = Instance.new("UIListLayout", f); local a = frame(f, S(0, 10, 0, 30)); local b = frame(f, S(0, 10, 0, 30)); local s = tostring(l.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); g:Destroy(); s = s .. " // " .. tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("M3.twoLists", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l1 = Instance.new("UIListLayout", f); l1.Padding = UDim.new(0, 4); local l2 = Instance.new("UIListLayout", f); l2.FillDirection = Enum.FillDirection.Horizontal; l2.Padding = UDim.new(0, 9); local a = frame(f, S(0, 10, 0, 30)); local b = frame(f, S(0, 10, 0, 30)); local s = tostring(l1.AbsoluteContentSize) .. " " .. tostring(l2.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("M4.listAndPage", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local p = Instance.new("UIPageLayout", f); local a = frame(f, S(0, 10, 0, 30)); local b = frame(f, S(0, 10, 0, 30)); local s = tostring(l.AbsoluteContentSize) .. " " .. tostring(p.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("M5.twoPaddingsTwoScales", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local p1 = Instance.new("UIPadding", f); p1.PaddingLeft = UDim.new(0, 10); local p2 = Instance.new("UIPadding", f); p2.PaddingLeft = UDim.new(0, 30); p2.PaddingTop = UDim.new(0, 7); local a = frame(f, S(0, 10, 0, 30), P(0, 0, 0, 0)); local s = rect(a); p1:Destroy(); s = s .. " / " .. rect(a); local c1 = Instance.new("UISizeConstraint", f); c1.MaxSize = Vector2.new(150, 150); local c2 = Instance.new("UISizeConstraint", f); c2.MaxSize = Vector2.new(120, 180); s = s .. " / " .. rect(f); local r1 = Instance.new("UIAspectRatioConstraint", f); r1.AspectRatio = 2; local r2 = Instance.new("UIAspectRatioConstraint", f); r2.AspectRatio = 3; s = s .. " / " .. rect(f); sg:Destroy(); return s end)
-- SortOrder.Custom
try("C1.customSortList", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local names = { "b", "a", "c" }; local items = {}; for i, n in ipairs(names) do local x = frame(f, S(0, 10, 0, 10 * i)); x.Name = n; x.LayoutOrder = 4 - i; items[i] = x end; local function all() return rect(items[1]) .. " " .. rect(items[2]) .. " " .. rect(items[3]) end; local s = tostring(l.SortOrder) .. ": " .. all(); local ok, e = pcall(function() l.SortOrder = Enum.SortOrder.Custom end); s = s .. " / " .. tostring(ok) .. " " .. tostring(l.SortOrder) .. ": " .. all(); l.SortOrder = Enum.SortOrder.Name; s = s .. " / name: " .. all(); l.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " / order: " .. all(); sg:Destroy(); return s end)
try("C2.customSortGrid", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local names = { "b", "a", "c" }; local items = {}; for i, n in ipairs(names) do local x = frame(f); x.Name = n; x.LayoutOrder = 4 - i; items[i] = x end; local function all() return tostring(items[1].AbsolutePosition) .. " " .. tostring(items[2].AbsolutePosition) .. " " .. tostring(items[3].AbsolutePosition) end; local s = tostring(g.SortOrder) .. ": " .. all(); pcall(function() g.SortOrder = Enum.SortOrder.Custom end); s = s .. " / " .. tostring(g.SortOrder) .. ": " .. all(); g.SortOrder = Enum.SortOrder.Name; s = s .. " / name: " .. all(); sg:Destroy(); return s end)
-- constraints in a grid
try("G1.minSizeInGrid", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local a = frame(f); local c = Instance.new("UISizeConstraint", a); c.MinSize = Vector2.new(120, 0); local b = frame(f); local d = frame(f); local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d); c.MinSize = Vector2.new(0, 0); c.MaxSize = Vector2.new(30, 10); s = s .. " // " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("G2.wideMinInNarrowGrid", function() local sg = gui(); local f = frame(sg, S(0, 100, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local a = frame(f); local c = Instance.new("UISizeConstraint", a); c.MinSize = Vector2.new(300, 0); local b = frame(f); local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b); sg:Destroy(); return s end)
try("G3.aspectInGridAndList", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local a = frame(f); Instance.new("UIAspectRatioConstraint", a).AspectRatio = 1; local b = frame(f); local s = rect(a) .. " / " .. rect(b); local f2 = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f2); local x = frame(f2, S(0, 60, 0, 20)); Instance.new("UIAspectRatioConstraint", x).AspectRatio = 1; local y = frame(f2, S(0, 10, 0, 30)); s = s .. " // " .. tostring(l.AbsoluteContentSize) .. " / " .. rect(x) .. " / " .. rect(y); sg:Destroy(); return s end)
try("G4.scaleInList", function() local sg = gui(); local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local a = frame(f, S(0, 10, 0, 20)); Instance.new("UIScale", a).Scale = 2; local b = frame(f, S(0, 10, 0, 30)); local s = tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b); local f2 = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f2); g.CellSize = S(0, 50, 0, 20); local x = frame(f2); Instance.new("UIScale", x).Scale = 2; local y = frame(f2); s = s .. " // " .. tostring(g.AbsoluteContentSize) .. " / " .. rect(x) .. " / " .. rect(y); sg:Destroy(); return s end)
emit("DONE")
