-- Real-client probe: nested AutomaticSize frames with scale-sized contents; ScrollingFrame canvas references.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui16.txt"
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
local Z = S(0, 0, 0, 0)
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
local function size(g) return tostring(g.AbsoluteSize) end
local function h(g) return tostring(g.AbsoluteSize.Y) end
local function make(parent, sz, pos, axes, class)
	local f = Instance.new(class or "Frame"); f.Size = sz; f.Position = pos or Z; f.AutomaticSize = axes or A.None
	if f:IsA("TextLabel") then f.Text = "Hello there"; f.TextSize = 14; f.Font = Enum.Font.SourceSans end
	f.Parent = parent
	return f
end
local function top(axes, base, y) return make(sg, base or S(0, 200, 0, 100), S(0, 100, 0, y or 100), axes or A.Y) end
local function list(parent, pad, dir)
	local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, pad or 0); l.SortOrder = Enum.SortOrder.LayoutOrder
	if dir then l.FillDirection = dir end
	l.Parent = parent
	return l
end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
try("P1.leafKinds", function()
	local f = top(); local g = make(f, S(1, 0, 0.5, 0), Z, A.Y)
	local s = "autoLeaf " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0), Z, A.Y); s = s .. " || autoLeaf1.5 " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0)); local a = make(g, S(0, 10, 0, 10)); s = s .. " || plainWithPx " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(0, 10, 0, 10)); s = s .. " || plain1.5WithPx " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 1, 0)); s = s .. " || plain1.5WithFull " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 0.5, 0)); s = s .. " || plain1.5WithHalf " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); local c = Instance.new("UICorner"); c.Parent = g; s = s .. " || plain1.5WithCorner " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0), Z, A.None, "TextLabel"); s = s .. " || label1.5 " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0), Z, A.None, "ScrollingFrame"); s = s .. " || scroll1.5 " .. h(f) .. " " .. h(g); f:Destroy()
	return s
end)
try("P2.plainChains", function()
	local s = ""
	for _, y in ipairs({ 100, 200 }) do
		local f = top(A.Y, nil, y); local g = make(f, S(1, 0, 1.5, 0)); local a = make(g, S(1, 0, 2, 0))
		s = s .. " || y" .. y .. " " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	end
	local f = top(A.Y, S(0, 200, 0, 300)); local g = make(f, S(1, 0, 1.5, 0)); local a = make(g, S(1, 0, 2, 0))
	s = s .. " || base300 " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0))
	s = s .. " || base0 " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0)); local b = make(a, S(1, 0, 3, 0))
	s = s .. " || depth3 " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0)); a = make(g, S(1, 0, 0.5, 0)); b = make(a, S(1, 0, 0.5, 0))
	s = s .. " || depth3halves " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1, 0)); a = make(g, S(1, 0, 1, 0))
	s = s .. " || ones " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.2, 0)); a = make(g, S(1, 0, 2, 0))
	s = s .. " || fifthThenTwo " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0), S(0, 0, 0.5, 0))
	s = s .. " || childMoved " .. h(f) .. " " .. rect(g) .. " " .. rect(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0)); local e = make(f, S(1, 0, 0.25, 0))
	s = s .. " || withLeafSibling " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(e); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0, 60)); a = make(g, S(1, 0, 2, 0)); e = make(f, S(1, 0, 1.5, 0))
	s = s .. " || pxHolderAndLeaf " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(e); f:Destroy()
	return s
end)
try("P3.autoChains", function()
	local s = ""
	for _, y in ipairs({ 100, 200 }) do
		local f = top(A.Y, nil, y); local g = make(f, S(1, 0, 0.5, 0), Z, A.Y); local a = make(g, S(1, 0, 2, 0))
		s = s .. " || y" .. y .. " " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	end
	local f = top(A.Y, S(0, 200, 0, 700)); local g = make(f, S(1, 0, 0.5, 0), Z, A.Y); local a = make(g, S(1, 0, 2, 0))
	s = s .. " || base700 " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); a = make(g, S(1, 0, 0.5, 0))
	s = s .. " || halfHalf " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); a = make(g, S(0, 10, 0, 30))
	s = s .. " || halfPx " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), S(0, 0, 0, 40), A.Y); a = make(g, S(1, 0, 2, 0))
	s = s .. " || movedDown40 " .. h(f) .. " " .. rect(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); a = make(g, S(1, 0, 2, 0)); local e = make(f, S(1, 0, 0.25, 0))
	s = s .. " || withLeafSibling " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(e); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); local k = make(g, S(1, 0, 0.5, 0), Z, A.Y); a = make(k, S(1, 0, 2, 0))
	s = s .. " || threeAutos " .. h(f) .. " " .. h(g) .. " " .. h(k) .. " " .. h(a); f:Destroy()
	f = top(A.XY); g = make(f, S(0.5, 0, 0.5, 0), Z, A.XY); a = make(g, S(2, 0, 2, 0))
	s = s .. " || bothAxes " .. size(f) .. " " .. size(g) .. " " .. size(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y, "TextLabel"); g.TextWrapped = true
	s = s .. " || autoLabel " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); list(g, 3); a = make(g, S(1, 0, 0.5, 0)); local b = make(g, S(1, 0, 0.75, 0))
	s = s .. " || listedInner " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	return s
end)
try("P4.listParents", function()
	local f = top(); list(f, 3); local g = make(f, S(1, 0, 1.5, 0)); local a = make(g, S(1, 0, 2, 0))
	local s = "plainChain " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); list(f, 3); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); a = make(g, S(1, 0, 2, 0))
	s = s .. " || autoChain " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); list(f, 3); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); list(g, 3); a = make(g, S(1, 0, 0.5, 0)); local b = make(g, S(1, 0, 0.75, 0))
	s = s .. " || listInList " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	f = top(); list(f, 3); g = make(f, S(1, 0, 0.5, 0)); a = make(f, S(1, 0, 0, 0), Z, A.Y); b = make(a, S(1, 0, 0, 70))
	s = s .. " || plainAndAuto " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); list(f, 3); g = make(f, S(1, 0, 0.5, 0)); g.LayoutOrder = 2; a = make(f, S(1, 0, 0, 40)); a.LayoutOrder = 1; a.Visible = false
	s = s .. " || hiddenSibling " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); local l = list(f, 3); l.VerticalAlignment = Enum.VerticalAlignment.Bottom; g = make(f, S(1, 0, 0.25, 0)); a = make(f, S(1, 0, 0.25, 0))
	s = s .. " || bottomAligned " .. rect(f) .. " " .. rect(g) .. " " .. rect(a); f:Destroy()
	f = top(); l = list(f, 3); l.Wraps = true; l.FillDirection = Enum.FillDirection.Horizontal; g = make(f, S(0.6, 0, 0.25, 0)); a = make(f, S(0.6, 0, 0.25, 0))
	s = s .. " || wraps " .. rect(f) .. " " .. rect(g) .. " " .. rect(a) .. " content=" .. tostring(l.AbsoluteContentSize); f:Destroy()
	return s
end)
local function scroll(w, hh, autoCanvas, canvas)
	local sf = Instance.new("ScrollingFrame"); sf.Size = S(0, w, 0, hh); sf.Position = S(0, 100, 0, 100)
	sf.CanvasSize = canvas or Z; sf.AutomaticCanvasSize = autoCanvas or A.None; sf.ScrollBarThickness = 10
	sf.Parent = sg
	return sf
end
local function sfinfo(sf) return "win=" .. tostring(sf.AbsoluteWindowSize) .. " canvas=" .. tostring(sf.AbsoluteCanvasSize) end
try("P5.scrollReferences", function()
	local sf = scroll(378, 166, A.Y, S(2, 0, 0, 0)); local a = make(sf, S(1, 0, 0.5, 0))
	local s = "autoY canvasX2 " .. sfinfo(sf) .. " | " .. size(a); sf:Destroy()
	sf = scroll(378, 166, A.X, S(0, 0, 2, 0)); a = make(sf, S(0.5, 0, 1, 0)); s = s .. " || autoX canvasY2 " .. sfinfo(sf) .. " | " .. size(a); sf:Destroy()
	sf = scroll(378, 166, A.Y, S(0, 0, 0, 0)); local p = Instance.new("UIPadding"); p.PaddingLeft = UDim.new(0, 20); p.PaddingTop = UDim.new(0, 30); p.PaddingBottom = UDim.new(0, 10); p.Parent = sf
	a = make(sf, S(1, 0, 1, 0)); s = s .. " || autoY padded " .. sfinfo(sf) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.None, S(0, 0, 0, 600)); p = Instance.new("UIPadding"); p.PaddingLeft = UDim.new(0, 20); p.PaddingTop = UDim.new(0, 30); p.PaddingBottom = UDim.new(0, 10); p.Parent = sf
	a = make(sf, S(1, 0, 1, 0)); s = s .. " || none600 padded " .. sfinfo(sf) .. " | " .. rect(a); sf:Destroy()
	sf = scroll(378, 166, A.Y); list(sf, 3); local f = make(sf, S(1, 0, 0, 0), Z, A.Y); list(f, 3)
	local t = make(f, S(1, 0, 0, 0), Z, A.Y, "TextLabel"); t.TextWrapped = true; t.Text = string.rep("Hello there this is a longer line of text for the label ", 30)
	local u = make(f, S(1, 0, 0, 200))
	s = s .. " || chatLike " .. sfinfo(sf) .. " | " .. rect(f) .. " | " .. rect(t) .. " | " .. rect(u); sf:Destroy()
	sf = scroll(378, 166, A.Y); list(sf, 3)
	for i = 1, 3 do t = make(sf, S(1, 0, 0, 0), Z, A.Y, "TextLabel"); t.TextWrapped = true; t.Text = string.rep("Hello there this is a longer line of text for the label ", 4) end
	u = make(sf, S(1, 0, 0, 90))
	s = s .. " || messages " .. sfinfo(sf) .. " | " .. rect(t) .. " | " .. rect(u); sf:Destroy()
	sf = scroll(378, 166, A.None, S(0, 0, 0, 900)); list(sf, 3)
	t = make(sf, S(1, 0, 0, 0), Z, A.Y, "TextLabel"); t.TextWrapped = true; t.Text = string.rep("Hello there this is a longer line of text for the label ", 30)
	s = s .. " || tallCanvasText " .. sfinfo(sf) .. " | " .. rect(t); sf:Destroy()
	return s
end)
emit("DONE")
