-- Real-client probe: SortOrder.Custom, grid spans and sizes, values clamped at write.
-- No :Connect, no HttpGet, no endless yields.
local NAME = "gui8.txt"
local out = {}
local function emit(s)
	table.insert(out, s)
	pcall(writefile, NAME, table.concat(out, "\n"))
end
local function try(name, f)
	local ok, a = pcall(f)
	emit(name .. "=" .. tostring(ok) .. " " .. tostring(a))
end
local hui
do
	local ok, h = pcall(function() return gethui() end)
	if ok and typeof(h) == "Instance" then hui = h else hui = game:GetService("CoreGui") end
end
local sg = Instance.new("ScreenGui"); sg.ResetOnSpawn = false; sg.IgnoreGuiInset = true; sg.Parent = hui
local S = UDim2.new
local V = Vector2.new
local function frame(parent, size, pos, name)
	local f = Instance.new("Frame"); f.Size = size or S(0, 100, 0, 50); f.Position = pos or S(0, 10, 0, 20)
	if name then f.Name = name end
	f.Parent = parent
	return f
end
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function pos(g) return tostring(g.AbsolutePosition) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
-- SortOrder.Custom
local function named(f, sizes)
	local items = {}
	for i, n in ipairs({ "b", "a", "c" }) do
		local x = frame(f, sizes and S(0, 10, 0, 10 * i) or nil, nil, n); x.LayoutOrder = 4 - i; items[i] = x
	end
	return items
end
local function order(items)
	local list = table.clone(items)
	table.sort(list, function(p, q) local a, b = p.AbsolutePosition, q.AbsolutePosition; if a.Y ~= b.Y then return a.Y < b.Y end return a.X < b.X end)
	local names = {}
	for i, x in ipairs(list) do names[i] = x.Name end
	return table.concat(names, "")
end
try("C1.listFromLayoutOrder", function()
	local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local items = named(f, true)
	local s = "name:" .. order(items)
	l.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " order:" .. order(items)
	l.SortOrder = Enum.SortOrder.Custom; s = s .. " custom:" .. order(items)
	local z = frame(f, S(0, 10, 0, 5), nil, "0"); z.LayoutOrder = 0; table.insert(items, z); s = s .. " +0:" .. order(items)
	local y = frame(f, S(0, 10, 0, 5), nil, "z"); y.LayoutOrder = -5; table.insert(items, y); s = s .. " +z:" .. order(items)
	items[1].Name = "y"; s = s .. " b>y:" .. order(items)
	items[2].LayoutOrder = 99; s = s .. " a.order99:" .. order(items)
	f:Destroy(); return s
end)
try("C2.listCustomFirst", function()
	local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout"); l.SortOrder = Enum.SortOrder.Custom; l.Parent = f
	local items = named(f, true)
	local s = "custom:" .. order(items)
	l.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " order:" .. order(items)
	l.SortOrder = Enum.SortOrder.Custom; s = s .. " custom:" .. order(items)
	l.SortOrder = Enum.SortOrder.Name; s = s .. " name:" .. order(items)
	f:Destroy(); return s
end)
try("C3.setCustomSortFunction", function()
	local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f); local items = named(f, true)
	l.SortOrder = Enum.SortOrder.Custom
	local ok, e = pcall(function() l:SetCustomSortFunction(function(a, b) return a.Name > b.Name end) end)
	local s = tostring(ok) .. " " .. tostring(e) .. " -> " .. order(items)
	local ok2, e2 = pcall(function() l:ApplyLayout() end)
	s = s .. " apply=" .. tostring(ok2) .. " " .. tostring(e2) .. " -> " .. order(items)
	f:Destroy(); return s
end)
try("C4.gridAndTable", function()
	local f = frame(sg, S(0, 200, 0, 200)); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local items = named(f)
	local s = "grid name:" .. order(items)
	g.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " order:" .. order(items)
	g.SortOrder = Enum.SortOrder.Custom; s = s .. " custom:" .. order(items)
	f:Destroy()
	f = frame(sg, S(0, 200, 0, 200)); local p = Instance.new("UIPageLayout", f); items = named(f)
	s = s .. " / page " .. tostring(p.SortOrder) .. ":" .. order(items)
	p.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " order:" .. order(items)
	p.SortOrder = Enum.SortOrder.Custom; s = s .. " custom:" .. order(items)
	f:Destroy()
	f = frame(sg, S(0, 200, 0, 200)); local t = Instance.new("UITableLayout", f); items = named(f)
	s = s .. " / table " .. tostring(t.SortOrder) .. ":" .. order(items)
	t.SortOrder = Enum.SortOrder.LayoutOrder; s = s .. " order:" .. order(items)
	t.SortOrder = Enum.SortOrder.Custom; s = s .. " custom:" .. order(items)
	f:Destroy(); return s
end)
-- Grid spans. Frame 200x200 at 10, 20 (reads 10, -38); cells 50x20, padding 5.
local function grid(w, h, set)
	local f = frame(sg, S(0, w or 200, 0, h or 200)); local g = Instance.new("UIGridLayout"); g.CellSize = S(0, 50, 0, 20)
	if set then set(g) end
	g.Parent = f
	return f, g
end
local function cell(f, name, min, max)
	local x = frame(f, nil, nil, name)
	if min or max then
		local c = Instance.new("UISizeConstraint")
		if max then c.MaxSize = max end
		if min then c.MinSize = min end
		c.Parent = x
	end
	return x
end
local function span(name, min, max, set, w, h)
	try(name, function()
		local f, g = grid(w, h, set); local a = cell(f, "a", min, max); local b = cell(f, "b"); local d = cell(f, "d")
		local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " " .. tostring(g.AbsoluteCellSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d)
		f:Destroy(); return s
	end)
end
span("G1.min60x30", V(60, 30))
span("G2.min120x20", V(120, 20))
span("G3.min20x0", V(20, 0))
span("G4.min0x30", V(0, 30))
span("G5.min50x20", V(50, 20))
span("G6.min51x20", V(51, 20))
span("G7.min105x20", V(105, 20))
span("G8.min106x20", V(106, 20))
span("G9.min0x30max30", V(0, 30), V(30, math.huge))
span("G10.max30x10", nil, V(30, 10))
span("G11.max80x40", nil, V(80, 40))
span("G12.min60x30vertical", V(60, 30), nil, function(g) g.FillDirection = Enum.FillDirection.Vertical end)
span("G13.min120maxCells2", V(120, 0), nil, function(g) g.FillDirectionMaxCells = 2 end)
span("G14.min120bottomRight", V(120, 0), nil, function(g) g.StartCorner = Enum.StartCorner.BottomRight end)
span("G15.min120centered", V(120, 0), nil, function(g) g.HorizontalAlignment = Enum.HorizontalAlignment.Center; g.VerticalAlignment = Enum.VerticalAlignment.Center end)
span("G16.min500", V(500, 0))
span("G17.min120x50narrow", V(120, 50), nil, nil, 100, 200)
try("G18.spanAfterPlain", function()
	local f, g = grid(); local a = cell(f, "a"); local b = cell(f, "b", V(120, 0)); local d = cell(f, "d"); local e = cell(f, "e"); local h = cell(f, "h", V(60, 30)); local k = cell(f, "k")
	local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d) .. " / " .. rect(e) .. " / " .. rect(h) .. " / " .. rect(k)
	f:Destroy(); return s
end)
try("G19.aspectAndScaleAndAnchor", function()
	local f, g = grid(); local a = cell(f, "a", V(120, 0)); Instance.new("UIAspectRatioConstraint", a).AspectRatio = 1
	local b = cell(f, "b"); Instance.new("UIAspectRatioConstraint", b).AspectRatio = 5
	local d = cell(f, "d"); Instance.new("UIScale", d).Scale = 0.5; d.AnchorPoint = V(1, 1)
	local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d)
	f:Destroy(); return s
end)
try("G20.listConstraints", function()
	local f = frame(sg, S(0, 200, 0, 200)); local l = Instance.new("UIListLayout", f)
	local a = frame(f, S(0, 10, 0, 20), nil, "a"); local c = Instance.new("UISizeConstraint", a); c.MinSize = V(120, 0)
	local b = frame(f, S(0, 300, 0, 30), nil, "b"); c = Instance.new("UISizeConstraint", b); c.MaxSize = V(150, 10)
	local s = tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b)
	f:Destroy(); return s
end)
try("G21.oddCells", function()
	local function with(cellSize, padding)
		local f, g = grid(nil, nil, function(g) g.CellSize = cellSize; if padding then g.CellPadding = padding end end)
		local a = cell(f, "a"); local b = cell(f, "b"); local d = cell(f, "d")
		local s = tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " " .. tostring(g.AbsoluteCellSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(d)
		f:Destroy(); return s
	end
	local parts = {}
	local function add(label, ...) local ok, s = pcall(with, ...); table.insert(parts, label .. " " .. tostring(ok) .. " " .. tostring(s)) end
	add("zero", S(0, 0, 0, 0))
	add("negW", S(0, -10, 0, 20))
	add("negPad", S(0, 50, 0, 20), S(0, -60, 0, 0))
	add("padEq", S(0, 50, 0, 20), S(0, -50, 0, -20))
	add("infW", S(math.huge, 0, 0, 20))
	add("hugeW", S(0, 5000, 0, 20))
	add("scale", S(0.5, 0, 0.25, 0))
	add("scaleOver", S(0.6, 0, 0.6, 0))
	return table.concat(parts, " | ")
end)
try("G22.maxCells", function()
	local parts = {}
	for _, n in ipairs({ -1, 0, 1, 2, 1e9 }) do
		local f, g = grid(); local ok, e = pcall(function() g.FillDirectionMaxCells = n end)
		local a = cell(f, "a"); local b = cell(f, "b"); local d = cell(f, "d")
		table.insert(parts, tostring(n) .. " " .. tostring(ok) .. " reads " .. tostring(g.FillDirectionMaxCells) .. " " .. tostring(g.AbsoluteContentSize) .. " " .. tostring(g.AbsoluteCellCount) .. " / " .. pos(a) .. " / " .. pos(b) .. " / " .. pos(d))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
-- Values clamped (or not) at write.
local function writes(make, prop, values, after)
	local parts = {}
	for _, v in ipairs(values) do
		local inst, done = make()
		local ok, e = pcall(function() inst[prop] = v end)
		local s = tostring(v) .. " " .. tostring(ok) .. " reads " .. tostring(inst[prop])
		if after then local ok2, r = pcall(after, inst); s = s .. " -> " .. tostring(ok2) .. " " .. tostring(r) end
		table.insert(parts, s)
		if done then done() end
	end
	return table.concat(parts, " | ")
end
try("V1.aspectRatio", function()
	return writes(function() local f = frame(sg); local c = Instance.new("UIAspectRatioConstraint", f); return c, function() f:Destroy() end end, "AspectRatio", { 0, -1, 0.001, 1e-9, 1e9 }, function(c) return rect(c.Parent) end)
end)
try("V2.uiScale", function()
	return writes(function() local f = frame(sg); frame(f, S(0.5, 0, 0.5, 0), S(0, 5, 0, 5), "kid"); local c = Instance.new("UIScale", f); return c, function() f:Destroy() end end, "Scale", { 0, -1, -0.5, 1e-9, 1e9 }, function(c) return rect(c.Parent) .. " kid " .. rect(c.Parent.kid) end)
end)
try("V3.screenScale", function()
	return writes(function() local g = Instance.new("ScreenGui"); g.IgnoreGuiInset = true; g.Parent = hui; frame(g, S(0.5, 0, 0.5, 0), S(0, 5, 0, 5), "kid"); local c = Instance.new("UIScale", g); return c, function() g:Destroy() end end, "Scale", { 0, -1, 2 }, function(c) return rect(c.Parent) .. " kid " .. rect(c.Parent.kid) end)
end)
try("V4.flexRatios", function()
	local function make()
		local f = frame(sg, S(0, 200, 0, 50)); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
		local a = frame(f, S(0, 50, 0, 20), nil, "a"); frame(f, S(0, 50, 0, 20), nil, "b")
		local x = Instance.new("UIFlexItem", a); x.FlexMode = Enum.UIFlexMode.Custom
		return x, function() f:Destroy() end
	end
	local after = function(x) return rect(x.Parent) .. " b " .. rect(x.Parent.Parent.b) end
	return "grow: " .. writes(make, "GrowRatio", { -1, 0, 1, 0 / 0, math.huge }, after) .. " || shrink: " .. writes(make, "ShrinkRatio", { -1, 0 / 0, math.huge }, after)
end)
try("V5.textSizes", function()
	local function label() local t = Instance.new("TextLabel"); t.Size = S(0, 200, 0, 50); t.Text = "Hello"; t.Font = Enum.Font.SourceSans; t.TextSize = 14; t.Parent = sg; return t, function() t:Destroy() end end
	local function con() local t = label(); local c = Instance.new("UITextSizeConstraint", t); return c, function() t:Destroy() end end
	return "TextSize: " .. writes(label, "TextSize", { 0, -5, 0.5, 100, 101, 1000, 0 / 0, math.huge }, function(t) return tostring(t.TextBounds) end)
		.. " || Min: " .. writes(con, "MinTextSize", { 0, -5, 200 }, function(c) return tostring(c.MaxTextSize) end)
		.. " || Max: " .. writes(con, "MaxTextSize", { 0, -5, 200, 0.5 }, function(c) return tostring(c.MinTextSize) end)
end)
try("V6.sizeConstraint", function()
	local function make() local f = frame(sg, S(0, 150, 0, 150)); local c = Instance.new("UISizeConstraint", f); return c, function() f:Destroy() end end
	local after = function(c) return "min " .. tostring(c.MinSize) .. " max " .. tostring(c.MaxSize) .. " " .. rect(c.Parent) end
	local s = "MinSize: " .. writes(make, "MinSize", { V(200, 200), V(-5, -5) }, after) .. " || MaxSize: " .. writes(make, "MaxSize", { V(100, 100), V(-5, -5), V(0, 0) }, after)
	local f = frame(sg, S(0, 150, 0, 150)); local c = Instance.new("UISizeConstraint", f); c.MaxSize = V(100, 100); c.MinSize = V(200, 200)
	s = s .. " || maxThenMin " .. after(c); f:Destroy()
	f = frame(sg, S(0, 150, 0, 150)); c = Instance.new("UISizeConstraint", f); c.MinSize = V(200, 200); c.MaxSize = V(100, 100)
	s = s .. " || minThenMax " .. after(c); f:Destroy()
	return s
end)
try("V7.scrolling", function()
	local function make() local s = Instance.new("ScrollingFrame"); s.Size = S(0, 200, 0, 100); s.CanvasSize = S(0, 0, 0, 400); s.Parent = sg; return s, function() s:Destroy() end end
	return "thickness: " .. writes(make, "ScrollBarThickness", { -5, 0, 1e6, 0.5 }, function(s) return tostring(s.AbsoluteWindowSize) end)
		.. " || canvasPosition: " .. writes(make, "CanvasPosition", { V(-50, -50), V(1e6, 1e6), V(0, 100.5) }, function(s) return tostring(s.AbsoluteCanvasSize) end)
end)
try("V8.misc", function()
	local f = frame(sg)
	local s = "border: " .. writes(function() return f end, "BorderSizePixel", { -5, 1e6, 2.7 })
		.. " || zindex: " .. writes(function() return f end, "ZIndex", { -5, 2.7, 1e12 })
		.. " || rotation: " .. writes(function() return f end, "Rotation", { 720, -1e9, 0 / 0 })
		.. " || transparency: " .. writes(function() return f end, "BackgroundTransparency", { -1, 5, 0 / 0 })
		.. " || layoutOrder: " .. writes(function() return f end, "LayoutOrder", { 2.7, -2.7, 1e12 })
	f:Destroy(); return s
end)
sg:Destroy()
emit("DONE")
