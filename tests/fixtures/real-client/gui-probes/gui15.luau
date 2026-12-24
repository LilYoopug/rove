-- Real-client probe: AutomaticSize frames holding children sized by scale; scroll bar insets; scaled rich text in big boxes.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui15.txt"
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
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function size(g) return tostring(g.AbsoluteSize) end
local function auto(parent, base, pos, axes, class)
	local f = Instance.new(class or "Frame"); f.Size = base; f.Position = pos or S(0, 100, 0, 100); f.AutomaticSize = axes
	f.Parent = parent or sg
	return f
end
local function kid(parent, sz, pos, class)
	local c = Instance.new(class or "Frame"); c.Size = sz
	if pos then c.Position = pos end
	if c:IsA("TextLabel") then c.Text = "Hello there"; c.TextSize = 14; c.Font = Enum.Font.SourceSans end
	c.Parent = parent
	return c
end
local function list(parent, pad, dir)
	local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, pad or 0); l.SortOrder = Enum.SortOrder.LayoutOrder
	if dir then l.FillDirection = dir end
	l.Parent = parent
	return l
end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
-- N: no layout object.
try("N1.half", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local a = kid(f, S(1, 0, 0.5, 0))
	local s = size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); a = kid(f, S(1, 0, 1, 0)); s = s .. " || one " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); a = kid(f, S(1, 0, 1.5, 0)); s = s .. " || oneAndHalf " .. size(f) .. " | " .. rect(a)
	task.wait(0.25); s = s .. " later " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); a = kid(f, S(1, 0, 4, 0)); s = s .. " || four " .. size(f) .. " | " .. rect(a); f:Destroy()
	return s
end)
try("N2.baseZero", function()
	local f = auto(nil, S(0, 200, 0, 0), nil, A.Y); local a = kid(f, S(1, 0, 1.5, 0))
	local s = size(f) .. " | " .. rect(a)
	local b = kid(f, S(0, 50, 0, 40)); s = s .. " || plus40px " .. size(f) .. " | " .. rect(a) .. " | " .. rect(b); f:Destroy()
	f = auto(nil, S(0, 200, 0, 0), nil, A.Y); b = kid(f, S(0, 50, 0, 40)); a = kid(f, S(1, 0, 1.5, 0))
	s = s .. " || fresh " .. size(f) .. " | " .. rect(a) .. " | " .. rect(b); f:Destroy()
	return s
end)
try("N3.history", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local a = kid(f, S(1, 0, 1.5, 0))
	local s = size(f) .. " | " .. rect(a)
	local b = kid(f, S(0, 10, 0, 10)); s = s .. " || added " .. size(f) .. " | " .. rect(a)
	b.Visible = false; s = s .. " || hidden " .. size(f) .. " | " .. rect(a)
	a.Size = S(1, 0, 1.25, 0); s = s .. " || resized " .. size(f) .. " | " .. rect(a)
	f.Size = S(0, 200, 0, 40); s = s .. " || base40 " .. size(f) .. " | " .. rect(a)
	f.AutomaticSize = A.None; s = s .. " || off " .. size(f) .. " | " .. rect(a)
	f.AutomaticSize = A.Y; s = s .. " || on " .. size(f) .. " | " .. rect(a)
	f:Destroy(); return s
end)
try("N4.positions", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.XY); local a = kid(f, S(0.5, 0, 0.5, 0), S(0.75, 0, 0.75, 0))
	local s = size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.XY); a = kid(f, S(0, 50, 0, 50), S(1, 0, 1, 0)); s = s .. " || offsetAtOne " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.XY); a = kid(f, S(0.5, 0, 0.5, 0), S(1, 0, 1, 0)); a.AnchorPoint = V(0.5, 0.5); s = s .. " || anchored " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), S(0.5, 0, 0.5, 0), A.XY); f.AnchorPoint = V(0.5, 0.5); a = kid(f, S(1.5, 0, 2, 0)); s = s .. " || ownAnchor " .. rect(f) .. " | " .. rect(a); f:Destroy()
	return s
end)
try("N5.nested", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local g = auto(f, S(1, 0, 0, 50), S(0, 0, 0, 0), A.Y); local a = kid(g, S(1, 0, 2, 0))
	local s = size(f) .. " | " .. rect(g) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); g = auto(f, S(1, 0, 0.5, 0), S(0, 0, 0, 0), A.Y); a = kid(g, S(1, 0, 2, 0))
	s = s .. " || scaleInner " .. size(f) .. " | " .. rect(g) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); g = auto(f, S(1, 0, 1.5, 0), S(0, 0, 0, 0), A.None); a = kid(g, S(1, 0, 2, 0))
	s = s .. " || plainInner " .. size(f) .. " | " .. rect(g) .. " | " .. rect(a); f:Destroy()
	return s
end)
try("N6.paddingAndConstraint", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0, 10); p.PaddingBottom = UDim.new(0, 20); p.Parent = f
	local a = kid(f, S(1, 0, 1.5, 0)); local s = size(f) .. " | " .. rect(a)
	p.PaddingTop = UDim.new(0.1, 0); p.PaddingBottom = UDim.new(0.2, 0); s = s .. " || scalePad " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local c = Instance.new("UISizeConstraint"); c.MaxSize = V(math.huge, 180); c.Parent = f; a = kid(f, S(1, 0, 1.5, 0))
	s = s .. " || max180 " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); c = Instance.new("UISizeConstraint"); c.MinSize = V(0, 300); c.Parent = f; a = kid(f, S(1, 0, 1.5, 0))
	s = s .. " || min300 " .. size(f) .. " | " .. rect(a); f:Destroy()
	f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local u = Instance.new("UIScale"); u.Scale = 2; u.Parent = f; a = kid(f, S(1, 0, 1.5, 0))
	s = s .. " || uiScale2 " .. size(f) .. " | " .. rect(a); f:Destroy()
	return s
end)
-- L: a UIListLayout.
local function listed(base, pos, axes, pad, dir, parent)
	local f = auto(parent, base, pos, axes); local l = list(f, pad, dir); return f, l
end
try("L1.fresh", function()
	local f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3)
	local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0)); local c = kid(f, S(1, 0, 0, 30))
	local s = size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. size(b) .. " | " .. rect(c)
	task.wait(0.25); s = s .. " later " .. size(f) .. " | " .. size(a); f:Destroy()
	f, l = listed(S(0, 200, 0, 0), nil, A.Y, 3); a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0)); c = kid(f, S(1, 0, 0, 30))
	s = s .. " || base0 " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 2000), nil, A.Y, 3); a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0)); c = kid(f, S(1, 0, 0, 30))
	s = s .. " || base2000 " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	return s
end)
try("L2.position", function()
	local s = ""
	for _, y in ipairs({ 0, 200, 400, 700 }) do
		local f, l = listed(S(0, 200, 0, 100), S(0, 100, 0, y), A.Y, 3)
		local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0)); local c = kid(f, S(1, 0, 0, 30))
		s = s .. " || y" .. y .. " " .. rect(f) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	end
	local f, l = listed(S(0, 200, 0, 100), S(0, 100, 1, -50), A.Y, 3); f.AnchorPoint = V(0, 1)
	local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || anchorBottom " .. rect(f) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 100), S(0, 100, 0.5, 0), A.Y, 3); f.AnchorPoint = V(0, 0.5)
	a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || anchorMiddle " .. rect(f) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	return s
end)
try("L3.sums", function()
	local s = ""
	for i, set in ipairs({ { 0.25, 0.25 }, { 1 }, { 0.5 }, { 2 }, { 0.5, 0.5 }, { 0.1 } }) do
		local f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); local kids = {}
		for j, v in ipairs(set) do kids[j] = kid(f, S(1, 0, v, 0)) end
		s = s .. " || " .. table.concat(set, "+") .. " " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(kids[1]); f:Destroy()
	end
	return s
end)
try("L4.horizontal", function()
	local f, l = listed(S(0, 100, 0, 50), nil, A.X, 3, Enum.FillDirection.Horizontal)
	local a = kid(f, S(0.5, 0, 1, 0)); local b = kid(f, S(0, 30, 1, 0))
	local s = rect(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. rect(b); f:Destroy()
	f, l = listed(S(0, 100, 0, 50), nil, A.XY, 3)
	a = kid(f, S(0.5, 0, 0.5, 0)); b = kid(f, S(0, 150, 0, 20))
	s = s .. " || crossAxis " .. rect(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. rect(b); f:Destroy()
	f, l = listed(S(0, 100, 0, 50), nil, A.X, 3)
	a = kid(f, S(0.5, 0, 0.5, 0)); b = kid(f, S(0, 150, 0, 20))
	s = s .. " || crossOnly " .. rect(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. rect(b); f:Destroy()
	return s
end)
try("L5.inParent", function()
	local p = Instance.new("Frame"); p.Size = S(0, 400, 0, 300); p.Position = S(0, 50, 0, 50); p.Parent = sg
	local f, l = listed(S(0, 200, 0, 100), S(0, 20, 0, 30), A.Y, 3, nil, p)
	local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0)); local c = kid(f, S(1, 0, 0, 30))
	local s = rect(f) .. " | " .. size(a) .. " | " .. size(b)
	local pad = Instance.new("UIPadding"); pad.PaddingTop = UDim.new(0, 10); pad.PaddingBottom = UDim.new(0, 40); pad.Parent = p
	s = s .. " || parentPadded " .. rect(f) .. " | " .. size(a) .. " | " .. size(b)
	p.ClipsDescendants = true; s = s .. " || clips " .. rect(f) .. " | " .. size(a)
	p:Destroy()
	p = Instance.new("ScrollingFrame"); p.Size = S(0, 400, 0, 300); p.Position = S(0, 50, 0, 50); p.CanvasSize = S(0, 0, 0, 900); p.Parent = sg
	f, l = listed(S(0, 200, 0, 100), S(0, 20, 0, 30), A.Y, 3, nil, p)
	a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || inScroll900 " .. rect(f) .. " | " .. size(a) .. " | " .. size(b); p:Destroy()
	return s
end)
try("L6.constraints", function()
	local f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); local c = Instance.new("UISizeConstraint"); c.MaxSize = V(math.huge, 300); c.Parent = f
	local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0))
	local s = size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0, 10); p.PaddingBottom = UDim.new(0, 20); p.Parent = f
	a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || padded " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. size(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 100), nil, A.Y, 0); l.Padding = UDim.new(0.1, 0)
	a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || scaleGap " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); local u = Instance.new("UIScale"); u.Scale = 2; u.Parent = f
	a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || uiScale2 " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	return s
end)
try("L7.nestedAndHistory", function()
	local f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); local g, m = listed(S(1, 0, 0, 50), S(0, 0, 0, 0), A.Y, 3, nil, f)
	local a = kid(g, S(1, 0, 0.5, 0)); local b = kid(g, S(0.5, 0, 0.75, 0))
	local s = size(f) .. " | " .. rect(g) .. " | " .. size(a) .. " | " .. size(b); f:Destroy()
	f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3); a = kid(f, S(1, 0, 0.5, 0)); b = kid(f, S(0.5, 0, 0.75, 0))
	s = s .. " || first " .. size(f) .. " | " .. size(a)
	local c = kid(f, S(1, 0, 0, 30)); s = s .. " added " .. size(f) .. " | " .. size(a)
	c.Visible = false; s = s .. " hidden " .. size(f) .. " | " .. size(a)
	f.Position = S(0, 100, 0, 300); s = s .. " moved " .. size(f) .. " | " .. size(a); f:Destroy()
	return s
end)
try("L8.gridAndText", function()
	local f = auto(nil, S(0, 200, 0, 100), nil, A.Y); local g = Instance.new("UIGridLayout"); g.CellSize = S(0.5, -5, 0.5, 0); g.CellPadding = S(0, 5, 0, 5); g.Parent = f
	local items = {}
	for i = 1, 5 do items[i] = kid(f, S(0, 10, 0, 10)) end
	local s = size(f) .. " content=" .. tostring(g.AbsoluteContentSize) .. " cell=" .. tostring(g.AbsoluteCellSize) .. " | " .. rect(items[5]); f:Destroy()
	local l; f, l = listed(S(0, 200, 0, 100), nil, A.Y, 3)
	local t = kid(f, S(1, 0, 0.5, 0), nil, "TextLabel"); t.TextScaled = true
	local u = kid(f, S(1, 0, 0, 0), nil, "TextLabel"); u.AutomaticSize = A.Y; u.TextWrapped = true; u.Text = string.rep("Hello there this is a longer line of text ", 4)
	s = s .. " || text " .. size(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. size(t) .. " b=" .. tostring(t.TextBounds) .. " | " .. rect(u) .. " b=" .. tostring(u.TextBounds); f:Destroy()
	return s
end)
-- S: ScrollingFrame leftovers.
local function scroll(w, h, autoCanvas, canvas, thickness)
	local sf = Instance.new("ScrollingFrame"); sf.Size = S(0, w, 0, h); sf.Position = S(0, 100, 0, 100)
	sf.CanvasSize = canvas or S(0, 0, 0, 0); sf.AutomaticCanvasSize = autoCanvas or A.None; sf.ScrollBarThickness = thickness or 10
	sf.Parent = sg
	return sf
end
local function sfinfo(sf) return "win=" .. tostring(sf.AbsoluteWindowSize) .. " canvas=" .. tostring(sf.AbsoluteCanvasSize) end
try("S1.insets", function()
	local I = Enum.ScrollBarInset
	local function one(autoCanvas, canvas, vInset, hInset, childSize, border)
		local sf = scroll(378, 166, autoCanvas, canvas)
		if vInset then sf.VerticalScrollBarInset = vInset end
		if hInset then sf.HorizontalScrollBarInset = hInset end
		if border then sf.BorderSizePixel = border end
		local a = kid(sf, childSize); local s = sfinfo(sf) .. " | " .. size(a); sf:Destroy(); return s
	end
	return "noneCanvas3 always " .. one(A.None, S(0, 0, 3, 0), I.Always, nil, S(1, 0, 0.5, 0))
		.. " || noneCanvas3 scrollbar " .. one(A.None, S(0, 0, 3, 0), I.ScrollBar, nil, S(1, 0, 0.5, 0))
		.. " || noneCanvas0 always " .. one(A.None, S(0, 0, 0, 0), I.Always, nil, S(1, 0, 0.5, 0))
		.. " || noneCanvas0 scrollbar " .. one(A.None, S(0, 0, 0, 0), I.ScrollBar, nil, S(1, 0, 0.5, 0))
		.. " || noneCanvas3 always border0 " .. one(A.None, S(0, 0, 3, 0), I.Always, nil, S(1, 0, 0.5, 0), 0)
		.. " || wide always both " .. one(A.None, S(3, 0, 3, 0), I.Always, I.Always, S(1, 0, 1, 0))
		.. " || autoXY always px300 " .. one(A.XY, nil, I.Always, nil, S(0, 300, 0, 400))
		.. " || autoXY always px378 " .. one(A.XY, nil, I.Always, nil, S(0, 378, 0, 400))
		.. " || autoXY always px368 " .. one(A.XY, nil, I.Always, nil, S(0, 368, 0, 400))
		.. " || autoXY always px500 " .. one(A.XY, nil, I.Always, nil, S(0, 500, 0, 400))
		.. " || autoXY none px500 " .. one(A.XY, nil, nil, nil, S(0, 500, 0, 400))
		.. " || autoXY both px500 " .. one(A.XY, nil, I.Always, I.Always, S(0, 500, 0, 400))
		.. " || autoY always px50 " .. one(A.Y, nil, I.Always, nil, S(0, 50, 0, 50))
		.. " || autoY hAlways px500 " .. one(A.Y, nil, nil, I.Always, S(0, 50, 0, 500))
end)
try("S2.autoCanvasContent", function()
	local sf = scroll(378, 166, A.Y); local l = list(sf, 3)
	local t = kid(sf, S(1, 0, 0, 0), nil, "TextLabel"); t.AutomaticSize = A.Y; t.TextWrapped = true; t.Text = string.rep("Hello there this is a longer line of text for the label ", 30)
	local s = sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(t); sf:Destroy()
	sf = scroll(378, 166, A.Y); local f = auto(sf, S(1, 0, 0, 50), S(0, 0, 0, 0), A.Y); local a = kid(f, S(1, 0, 0, 400))
	s = s .. " || autoChild " .. sfinfo(sf) .. " | " .. rect(f) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.Y); f = auto(sf, S(1, 0, 0.5, 0), S(0, 0, 0, 0), A.Y); a = kid(f, S(1, 0, 3, 0))
	s = s .. " || autoChildScale " .. sfinfo(sf) .. " | " .. rect(f) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.Y); l = list(sf, 3); f = auto(sf, S(1, 0, 0.5, 0), nil, A.Y); list(f, 3); a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(1, 0, 0.75, 0))
	s = s .. " || listedAutoChild " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(f) .. " | " .. size(a) .. " | " .. size(b); sf:Destroy()
	sf = scroll(378, 166, A.Y); local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0.1, 0); p.PaddingBottom = UDim.new(0.2, 0); p.Parent = sf; a = kid(sf, S(1, 0, 3, 0))
	s = s .. " || scalePad " .. sfinfo(sf) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.Y); sf.AutomaticSize = A.Y; a = kid(sf, S(1, 0, 1.5, 0))
	s = s .. " || bothAutos " .. rect(sf) .. " " .. sfinfo(sf) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.None); sf.AutomaticSize = A.Y; l = list(sf, 3); a = kid(sf, S(1, 0, 0.5, 0)); b = kid(sf, S(1, 0, 0.75, 0))
	s = s .. " || autoSizeList " .. rect(sf) .. " " .. sfinfo(sf) .. " | " .. size(a) .. " | " .. size(b); sf:Destroy()
	return s
end)
-- T: scaled text in boxes far larger than the text.
try("T1.bigBoxes", function()
	local function one(w, h, rich, text, wrapped)
		local t = Instance.new("TextLabel"); t.Size = S(0, w, 0, h); t.Font = Enum.Font.SourceSans; t.TextSize = 8; t.RichText = rich; t.Text = text; t.TextScaled = true
		if wrapped == false then t.TextWrapped = false end
		t.Parent = sg
		local s = tostring(t.TextBounds) .. " fits=" .. tostring(t.TextFits); t:Destroy(); return s
	end
	local long = string.rep("- New world! Canyons, Crown City, Volcano Base!\n", 6)
	return "plain " .. one(3000, 3000, false, "Hi") .. " || rich " .. one(3000, 3000, true, "Hi") .. " || rich bold " .. one(3000, 3000, true, "<b>Hi</b>")
		.. " || rich 20000 " .. one(20000, 20000, true, "Hi") .. " || rich tall " .. one(359, 16217, true, long) .. " || plain tall " .. one(359, 16217, false, long)
		.. " || rich wide " .. one(16000, 300, true, "Hi") .. " || rich sized " .. one(3000, 3000, true, '<font size="40">Hi</font>') .. " || rich 113 " .. one(359, 113, true, long)
end)
emit("DONE")
