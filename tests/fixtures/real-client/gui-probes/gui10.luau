-- Real-client probe: what room automatic text has (position, anchor, lists, scrolling), RichText scaling,
-- flex ratios, constraints min > max, error texts, table layout. Objects are kept in locals (no .Parent reads).
-- No :Connect, no HttpGet, no endless yields.
local NAME = "gui10.txt"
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
local S, V = UDim2.new, Vector2.new
local A = Enum.AutomaticSize
local LONG = "Hello there this is a longer line of text for the label"
local function frame(parent, w, h, x, y, name)
	local f = Instance.new("Frame"); f.Size = S(0, w or 100, 0, h or 50); f.Position = S(0, x or 0, 0, y or 0)
	if name then f.Name = name end
	f.Parent = parent
	return f
end
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function tl(parent, w, h, text, scaled, wrapped, auto, pos, anchor)
	local t = Instance.new("TextLabel")
	t.Size = S(0, w, 0, h); t.Position = pos or S(0, 0, 0, 0)
	if anchor then t.AnchorPoint = anchor end
	t.Text = text or "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans
	if scaled ~= nil then t.TextScaled = scaled end
	if wrapped ~= nil then t.TextWrapped = wrapped end
	t.AutomaticSize = auto or A.None
	t.Parent = parent
	return t
end
local function info(t) return rect(t) .. " b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
-- A: the room automatic text has. Frame 120x90 at 0, 0.
local function room(name, cases)
	try(name, function()
		local f = frame(sg, 120, 90)
		local parts = {}
		for _, c in ipairs(cases) do
			local t = tl(f, c.w or 0, c.h or 0, c.text, c.scaled ~= false, c.wrapped ~= false, c.auto or A.XY, c.pos, c.anchor)
			table.insert(parts, c[1] .. " " .. info(t)); t:Destroy()
		end
		f:Destroy(); return table.concat(parts, " / ")
	end)
end
room("A1.offsetPosition", {
	{ "at40,30" , pos = S(0, 40, 0, 30) }, { "at-30,-20", pos = S(0, -30, 0, -20) }, { "at0.5", pos = S(0.5, 0, 0.5, 0) },
	{ "at110,80", pos = S(0, 110, 0, 80) }, { "at120,90", pos = S(0, 120, 0, 90) }, { "at200,200", pos = S(0, 200, 0, 200) },
})
room("A2.anchors", {
	{ "anchor1,1 at1,1", pos = S(1, 0, 1, 0), anchor = V(1, 1) }, { "anchor.5 at.5", pos = S(0.5, 0, 0.5, 0), anchor = V(0.5, 0.5) },
	{ "anchor1,0 at1,0", pos = S(1, 0, 0, 0), anchor = V(1, 0) }, { "anchor0,1 at40,90", pos = S(0, 40, 0, 90), anchor = V(0, 1) },
	{ "anchor.5 at0", anchor = V(0.5, 0.5) },
})
room("A3.oneAxis", {
	{ "X h30 at40,70", h = 30, auto = A.X, pos = S(0, 40, 0, 70) }, { "Y w100 at40,70", w = 100, auto = A.Y, pos = S(0, 40, 0, 70) },
	{ "X h30 long at40", h = 30, auto = A.X, pos = S(0, 40, 0, 0), text = LONG }, { "Y w100 long at0,40", w = 100, auto = A.Y, pos = S(0, 0, 0, 40), text = LONG },
})
room("A4.plain", {
	{ "wrapped long at40", scaled = false, pos = S(0, 40, 0, 0), text = LONG }, { "wrapped long at-40", scaled = false, pos = S(0, -40, 0, 0), text = LONG },
	{ "nowrap long X at40", scaled = false, wrapped = false, auto = A.X, h = 20, pos = S(0, 40, 0, 0), text = LONG },
	{ "nowrap hello at100", scaled = false, wrapped = false, pos = S(0, 100, 0, 0) }, { "nowrap hello at90", scaled = false, wrapped = false, pos = S(0, 90, 0, 0) },
	{ "nowrap hello Y w100 at0,80", scaled = false, wrapped = false, auto = A.Y, w = 100, pos = S(0, 0, 0, 80) },
	{ "wrapped long anchor.5 at.5", scaled = false, pos = S(0.5, 0, 0.5, 0), anchor = V(0.5, 0.5), text = LONG },
})
room("B1.biggerThanParent", {
	{ "150x100 long", w = 150, h = 100, text = LONG }, { "150x100 plain long", w = 150, h = 100, text = LONG, scaled = false },
	{ "X 150x30 long", w = 150, h = 30, auto = A.X, text = LONG }, { "Y 150x30 long", w = 150, h = 30, auto = A.Y, text = LONG },
	{ "100x200 long", w = 100, h = 200, text = LONG },
})
try("A5.inList", function()
	local f = frame(sg, 120, 90); local l = Instance.new("UIListLayout", f)
	local a = frame(f, 10, 20, 0, 0, "a")
	local b = tl(f, 0, 0, "Hello", true, true, A.XY, S(0, 40, 0, 30)); b.Name = "b"
	local s = "second " .. info(b); b:Destroy()
	b = tl(f, 0, 0, LONG, false, true, A.XY, S(0, 40, 0, 30)); b.Name = "b"
	s = s .. " / plain " .. info(b); b:Destroy()
	l.FillDirection = Enum.FillDirection.Horizontal; a.Size = S(0, 50, 0, 20)
	b = tl(f, 0, 0, LONG, false, true, A.XY); b.Name = "b"
	s = s .. " / horizontal plain " .. info(b); b:Destroy()
	b = tl(f, 0, 0, LONG, true, true, A.XY); b.Name = "b"
	s = s .. " / horizontal scaled " .. info(b)
	f:Destroy(); return s
end)
try("A6.inScreenAndScroll", function()
	local t = tl(sg, 0, 0, "Hello", true, true, A.XY, S(0, 900, 0, 550)); local s = "screen at900,550 " .. info(t); t:Destroy()
	t = tl(sg, 0, 0, LONG, false, true, A.XY, S(0, 900, 0, 0)); s = s .. " / screen plain at900 " .. info(t); t:Destroy()
	local sf = Instance.new("ScrollingFrame"); sf.Size = S(0, 200, 0, 100); sf.CanvasSize = S(0, 0, 0, 400); sf.ScrollBarThickness = 12; sf.Parent = sg
	t = tl(sf, 0, 0, LONG, true, true, A.XY); s = s .. " / scroll " .. tostring(sf.AbsoluteWindowSize) .. " " .. tostring(sf.AbsoluteCanvasSize) .. " " .. info(t); t:Destroy()
	t = tl(sf, 0, 0, LONG, false, true, A.XY); s = s .. " / scroll plain " .. info(t); t:Destroy()
	sf.CanvasSize = S(0, 500, 0, 0)
	t = tl(sf, 0, 0, LONG, false, true, A.XY); s = s .. " / wide canvas plain " .. tostring(sf.AbsoluteCanvasSize) .. " " .. info(t); t:Destroy()
	sf:Destroy(); return s
end)
try("A7.parentChain", function()
	-- an automatic frame at an offset, holding automatic text
	local a = frame(sg, 300, 200)
	local b = Instance.new("Frame"); b.Size = S(0, 0, 0, 0); b.Position = S(0, 100, 0, 50); b.AutomaticSize = A.XY; b.Parent = a
	local t = tl(b, 0, 0, LONG, true, true, A.XY)
	local s = "auto parent at100,50 " .. rect(b) .. " " .. info(t)
	t.Position = S(0, 20, 0, 10); s = s .. " / text at20,10 " .. rect(b) .. " " .. info(t)
	local p = Instance.new("UIPadding", b); p.PaddingLeft = UDim.new(0, 30); p.PaddingBottom = UDim.new(0, 15)
	s = s .. " / padded parent " .. rect(b) .. " " .. info(t)
	a:Destroy(); return s
end)
-- C: RichText and scaling.
try("C1.richScaled", function()
	local function one(w, h, text, rich, auto, parent)
		local t = tl(parent or sg, w, h, text, true, true, auto); t.RichText = rich; local s = info(t); t:Destroy(); return s
	end
	local f = frame(sg, 300, 200)
	local s = "bold 300x200 " .. one(300, 200, "<b>Hello</b>", true) .. " / plain rich 300x200 " .. one(300, 200, "Hello", true) .. " / not rich 300x200 " .. one(300, 200, "Hello", false)
		.. " / bold 1000x600 " .. one(1000, 600, "<b>Hello</b>", true) .. " / plain rich 1000x600 " .. one(1000, 600, "Hello", true)
		.. " / font size 300x200 " .. one(300, 200, "<font size=\"20\">Hello</font>", true) .. " / auto plain rich " .. one(0, 0, "Hello", true, A.XY, f)
		.. " / bold 200x50 " .. one(200, 50, "<b>Hello</b>", true) .. " / empty 200x50 " .. one(200, 50, "", false) .. " / empty rich 200x50 " .. one(200, 50, "", true)
	local t = tl(sg, 300, 200, "<b>Hello</b>", true, true); t.RichText = true; local c = Instance.new("UITextSizeConstraint", t); c.MaxTextSize = 40
	s = s .. " / bold max40 " .. info(t); c.MaxTextSize = 100; s = s .. " / bold max100 " .. info(t); t:Destroy()
	f:Destroy(); return s
end)
-- D: flex ratios, with the objects in locals.
try("D1.flexGrow", function()
	local parts = {}
	for _, v in ipairs({ -1, 0, 1, 2, 0 / 0, math.huge, -math.huge }) do
		local f = frame(sg, 200, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
		local a = frame(f, 50, 20, 0, 0, "a"); local b = frame(f, 50, 20, 0, 0, "b")
		local x = Instance.new("UIFlexItem", a); x.FlexMode = Enum.UIFlexMode.Custom
		local y = Instance.new("UIFlexItem", b); y.FlexMode = Enum.UIFlexMode.Custom; y.GrowRatio = 1
		local ok, e = pcall(function() x.GrowRatio = v end)
		table.insert(parts, tostring(v) .. " " .. tostring(ok) .. " reads " .. tostring(x.GrowRatio) .. " a " .. rect(a) .. " b " .. rect(b) .. " content " .. tostring(l.AbsoluteContentSize))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("D2.flexShrink", function()
	local parts = {}
	for _, v in ipairs({ -1, 0, 1, 2, 0 / 0, math.huge }) do
		local f = frame(sg, 200, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
		local a = frame(f, 150, 20, 0, 0, "a"); local b = frame(f, 150, 20, 0, 0, "b")
		local x = Instance.new("UIFlexItem", a); x.FlexMode = Enum.UIFlexMode.Custom
		local y = Instance.new("UIFlexItem", b); y.FlexMode = Enum.UIFlexMode.Custom; y.ShrinkRatio = 1
		local ok, e = pcall(function() x.ShrinkRatio = v end)
		table.insert(parts, tostring(v) .. " " .. tostring(ok) .. " reads " .. tostring(x.ShrinkRatio) .. " a " .. rect(a) .. " b " .. rect(b) .. " content " .. tostring(l.AbsoluteContentSize))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("D3.flexAlone", function()
	local parts = {}
	for _, v in ipairs({ -1, 0 / 0, math.huge }) do
		local f = frame(sg, 200, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
		local a = frame(f, 50, 20, 0, 0, "a"); local b = frame(f, 50, 20, 0, 0, "b")
		local x = Instance.new("UIFlexItem", a); x.FlexMode = Enum.UIFlexMode.Custom; x.GrowRatio = v
		table.insert(parts, "grow " .. tostring(v) .. " a " .. rect(a) .. " b " .. rect(b))
		a.Size = S(0, 150, 0, 20); b.Size = S(0, 150, 0, 20); x.GrowRatio = 0; x.ShrinkRatio = v
		table.insert(parts, "shrink " .. tostring(v) .. " a " .. rect(a) .. " b " .. rect(b))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("D4.sizeConstraint", function()
	local parts = {}
	local function one(label, set)
		local f = frame(sg, 150, 150); local c = Instance.new("UISizeConstraint", f)
		local ok, e = pcall(set, c)
		table.insert(parts, label .. " " .. tostring(ok) .. " min " .. tostring(c.MinSize) .. " max " .. tostring(c.MaxSize) .. " " .. rect(f))
		f:Destroy()
	end
	one("min200", function(c) c.MinSize = V(200, 200) end)
	one("min-5", function(c) c.MinSize = V(-5, -5) end)
	one("max100", function(c) c.MaxSize = V(100, 100) end)
	one("max-5", function(c) c.MaxSize = V(-5, -5) end)
	one("max0", function(c) c.MaxSize = V(0, 0) end)
	one("max100 then min200", function(c) c.MaxSize = V(100, 100); c.MinSize = V(200, 200) end)
	one("min200 then max100", function(c) c.MinSize = V(200, 200); c.MaxSize = V(100, 100) end)
	one("min nan", function(c) c.MinSize = V(0 / 0, 20) end)
	one("max nan", function(c) c.MaxSize = V(0 / 0, 20) end)
	return table.concat(parts, " | ")
end)
try("D5.errorTexts", function()
	local parts = {}
	local function one(label, f) local ok, e = pcall(f); table.insert(parts, label .. ": " .. tostring(ok) .. " " .. tostring(e)) end
	one("aspect0", function() Instance.new("UIAspectRatioConstraint").AspectRatio = 0 end)
	one("aspect-1", function() Instance.new("UIAspectRatioConstraint").AspectRatio = -1 end)
	one("aspectNan", function() Instance.new("UIAspectRatioConstraint").AspectRatio = 0 / 0 end)
	one("maxCells-1", function() Instance.new("UIGridLayout").FillDirectionMaxCells = -1 end)
	one("scale-1", function() Instance.new("UIScale").Scale = -1 end)
	one("customSort", function() Instance.new("UIListLayout"):SetCustomSortFunction(function() return true end) end)
	one("customSortNil", function() Instance.new("UIListLayout"):SetCustomSortFunction(nil) end)
	one("applyLayout", function() Instance.new("UIListLayout"):ApplyLayout() end)
	one("textSize-5", function() Instance.new("TextLabel").TextSize = -5 end)
	one("lineHeight0", function() local t = Instance.new("TextLabel"); t.LineHeight = 0; return t.LineHeight end)
	one("lineHeight9", function() local t = Instance.new("TextLabel"); t.LineHeight = 9; return t.LineHeight end)
	one("maxVisible-5", function() local t = Instance.new("TextLabel"); t.MaxVisibleGraphemes = -5; return t.MaxVisibleGraphemes end)
	return table.concat(parts, " | ")
end)
-- T: table layout. Frame 200x200 at 10, 20 (reads 10, -38).
local function tableCase(name, set)
	try(name, function()
		local f = frame(sg, 200, 200, 10, 20); local t = Instance.new("UITableLayout")
		if set then set(t, f) end
		t.Parent = f
		local r1 = frame(f, 100, 50, 0, 0, "r1"); local r2 = frame(f, 100, 50, 0, 0, "r2")
		local c11 = frame(r1, 30, 10, 0, 0, "a"); local c12 = frame(r1, 40, 20, 0, 0, "b")
		local c21 = frame(r2, 50, 15, 0, 0, "a"); local c22 = frame(r2, 20, 25, 0, 0, "b"); local c23 = frame(r2, 10, 5, 0, 0, "c")
		local s = tostring(t.AbsoluteContentSize) .. " rows " .. rect(r1) .. " / " .. rect(r2) .. " cells " .. rect(c11) .. " / " .. rect(c12) .. " / " .. rect(c21) .. " / " .. rect(c22) .. " / " .. rect(c23)
		f:Destroy(); return s
	end)
end
tableCase("T1.table")
tableCase("T2.fillColumns", function(t) t.FillEmptySpaceColumns = true end)
tableCase("T3.fillRows", function(t) t.FillEmptySpaceRows = true end)
tableCase("T4.fillBoth", function(t) t.FillEmptySpaceColumns = true; t.FillEmptySpaceRows = true end)
tableCase("T5.padding", function(t) t.Padding = S(0, 5, 0, 7) end)
tableCase("T6.columnMajor", function(t) t.MajorAxis = Enum.TableMajorAxis.ColumnMajor end)
tableCase("T7.vertical", function(t) t.FillDirection = Enum.FillDirection.Horizontal end)
tableCase("T8.padded", function(t, f) local p = Instance.new("UIPadding", f); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7) end)
tableCase("T9.aligned", function(t) t.HorizontalAlignment = Enum.HorizontalAlignment.Center; t.VerticalAlignment = Enum.VerticalAlignment.Bottom end)
try("T10.rowSizes", function()
	local f = frame(sg, 200, 200, 10, 20); local t = Instance.new("UITableLayout", f)
	local r1 = frame(f, 100, 50, 0, 0, "r1"); local r2 = frame(f, 100, 50, 0, 0, "r2"); local r3 = frame(f, 100, 50, 0, 0, "r3")
	local c = frame(r2, 30, 10, 0, 0, "a")
	local c1 = Instance.new("UISizeConstraint", r1); c1.MinSize = V(60, 30)
	local s = tostring(t.AbsoluteContentSize) .. " rows " .. rect(r1) .. " / " .. rect(r2) .. " / " .. rect(r3) .. " cell " .. rect(c)
	local lbl = tl(r3, 0, 0, "Hello", false, false, A.XY)
	s = s .. " // text cell " .. tostring(t.AbsoluteContentSize) .. " rows " .. rect(r1) .. " / " .. rect(r2) .. " / " .. rect(r3) .. " cell " .. rect(c) .. " label " .. rect(lbl)
	f:Destroy(); return s
end)
sg:Destroy()
emit("DONE")
