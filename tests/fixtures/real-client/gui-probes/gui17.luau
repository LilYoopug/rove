-- Real-client probe: size limits on self-sizing frames, mixed nested chains, scale-sized self-sizing frames.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui17.txt"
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
local function top(axes, base, y, class) return make(sg, base or S(0, 200, 0, 100), S(0, 100, 0, y or 100), axes or A.Y, class) end
local function list(parent, pad, dir)
	local l = Instance.new("UIListLayout"); l.Padding = UDim.new(0, pad or 0); l.SortOrder = Enum.SortOrder.LayoutOrder
	if dir then l.FillDirection = dir end
	l.Parent = parent
	return l
end
local function limit(f, min, max)
	local c = Instance.new("UISizeConstraint")
	if min then c.MinSize = min end
	if max then c.MaxSize = max end
	c.Parent = f
	return c
end
local function pad(f, t, b)
	local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0, t); p.PaddingBottom = UDim.new(0, b); p.Parent = f
	return p
end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
try("Q1.maxSize", function()
	local f = top(); limit(f, nil, V(math.huge, 180)); local a = make(f, S(1, 0, 0, 300))
	local s = "pxChild " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(); limit(f, nil, V(math.huge, 180)); list(f, 3); a = make(f, S(1, 0, 0, 150)); local b = make(f, S(1, 0, 0, 150))
	s = s .. " || pxList " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(); limit(f, nil, V(math.huge, 180)); a = make(f, S(1, 0, 0, 100), S(0, 0, 0, 150))
	s = s .. " || pxChildMoved " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); limit(f, nil, V(math.huge, 180)); list(f, 3)
	for i = 1, 5 do make(f, S(1, 0, 0, 100)) end
	s = s .. " || fiveItems " .. h(f); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0), 100, "ScrollingFrame"); f.AutomaticCanvasSize = A.Y; f.CanvasSize = Z; f.ScrollBarThickness = 10; limit(f, nil, V(math.huge, 180)); list(f, 3)
	for i = 1, 5 do make(f, S(1, 0, 0, 100)) end
	s = s .. " || scrollFive " .. h(f) .. " win=" .. tostring(f.AbsoluteWindowSize) .. " canvas=" .. tostring(f.AbsoluteCanvasSize); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0), 100, "ScrollingFrame"); f.AutomaticCanvasSize = A.Y; f.CanvasSize = Z; f.ScrollBarThickness = 10; list(f, 3)
	for i = 1, 5 do make(f, S(1, 0, 0, 100)) end
	s = s .. " || scrollFiveNoLimit " .. h(f) .. " win=" .. tostring(f.AbsoluteWindowSize) .. " canvas=" .. tostring(f.AbsoluteCanvasSize); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0), 100, "ScrollingFrame"); f.AutomaticCanvasSize = A.Y; f.CanvasSize = Z; f.ScrollBarThickness = 10; list(f, 3)
	for i = 1, 9 do make(f, S(1, 0, 0, 100)) end
	s = s .. " || scrollNine " .. h(f) .. " win=" .. tostring(f.AbsoluteWindowSize) .. " canvas=" .. tostring(f.AbsoluteCanvasSize); f:Destroy()
	f = top(); limit(f, V(0, 300), nil); a = make(f, S(1, 0, 0, 50))
	s = s .. " || minPx " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0), 100, "TextLabel"); f.TextWrapped = true; f.Text = string.rep("Hello there this is a longer line of text ", 12); limit(f, nil, V(math.huge, 60))
	s = s .. " || textMax60 " .. size(f) .. " b=" .. tostring(f.TextBounds); f:Destroy()
	return s
end)
try("Q2.padding", function()
	local f = top(); pad(f, 10, 20); local a = make(f, S(1, 0, 0, 100))
	local s = "px " .. h(f) .. " " .. rect(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); pad(f, 10, 20); a = make(f, S(1, 0, 0, 100), S(0, 0, 0, 50))
	s = s .. " || pxMoved " .. h(f) .. " " .. rect(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); pad(f, 10, 20); list(f, 3); a = make(f, S(1, 0, 0, 100)); local b = make(f, S(1, 0, 0, 100))
	s = s .. " || pxList " .. h(f) .. " " .. rect(b); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); pad(f, 10, 20); a = make(f, S(1, 0, 0, 100)); b = make(f, S(1, 0, 0.5, 0))
	s = s .. " || pxAndHalf " .. h(f) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	f = top(A.Y, S(0, 200, 0, 0)); pad(f, 10, 20); a = make(f, S(1, 0, 0, 100)); b = make(f, S(1, 0, 1.5, 0))
	s = s .. " || pxAndOneAndHalf " .. h(f) .. " " .. h(a) .. " " .. h(b); f:Destroy()
	return s
end)
try("Q3.mixedChains", function()
	local f = top(); local g = make(f, S(1, 0, 1.5, 0)); local a = make(g, S(1, 0, 0, 300))
	local s = "plainPx300 " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0)); a = make(g, S(1, 0, 0, 300))
	s = s .. " || halfPx300 " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0)); local k = make(g, S(1, 0, 1, 0)); local b = make(k, S(1, 0, 0.5, 0))
	s = s .. " || leafAndHolder " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(k) .. " " .. h(b); f:Destroy()
	f = top(); g = make(f, S(1, 0, 0.5, 0), Z, A.Y); k = make(g, S(1, 0, 1.5, 0)); a = make(k, S(1, 0, 2, 0))
	s = s .. " || autoThenPlain " .. h(f) .. " " .. h(g) .. " " .. h(k) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); k = make(g, S(1, 0, 0.5, 0), Z, A.Y); a = make(k, S(1, 0, 2, 0))
	s = s .. " || plainThenAuto " .. h(f) .. " " .. h(g) .. " " .. h(k) .. " " .. h(a); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0)); local g2 = make(f, S(1, 0, 0.5, 0)); local a2 = make(g2, S(1, 0, 3, 0))
	s = s .. " || twoChains " .. h(f) .. " " .. h(g) .. " " .. h(a) .. " " .. h(g2) .. " " .. h(a2); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); a = make(g, S(1, 0, 2, 0)); a.Visible = false
	s = s .. " || hiddenLeaf " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0)); g.Visible = false; a = make(g, S(1, 0, 2, 0))
	s = s .. " || hiddenHolder " .. h(f) .. " " .. h(g); f:Destroy()
	f = top(); g = make(f, S(1, 0, 1.5, 0), Z, A.None, "TextLabel"); a = make(g, S(1, 0, 2, 0))
	s = s .. " || labelHolder " .. h(f) .. " " .. h(g) .. " " .. h(a); f:Destroy()
	return s
end)
try("Q4.scaleBases", function()
	local f = top(A.Y, S(0, 200, 0.5, 0)); local a = make(f, S(1, 0, 1.5, 0))
	local s = "half " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0.5, 0)); a = make(f, S(1, 0, 0.5, 0)); s = s .. " || halfHalf " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0.5, 0)); list(f, 3); a = make(f, S(1, 0, 0.5, 0)); s = s .. " || halfList " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0.5, 0), 300); a = make(f, S(1, 0, 1.5, 0)); s = s .. " || halfAt300 " .. h(f) .. " " .. h(a); f:Destroy()
	f = top(A.Y, S(0, 200, 0.5, 60)); a = make(f, S(1, 0, 1.5, 0)); s = s .. " || halfPlus60 " .. h(f) .. " " .. h(a); f:Destroy()
	local p = make(sg, S(0, 400, 0, 300), S(0, 50, 0, 50)); f = make(p, S(0, 200, 0.5, 0), S(0, 20, 0, 30), A.Y); a = make(f, S(1, 0, 1.5, 0))
	s = s .. " || inParent " .. h(f) .. " " .. h(a); p:Destroy()
	p = make(sg, S(0, 400, 0, 300), S(0, 50, 0, 50)); f = make(p, S(0, 200, 0, 100), S(0, 20, 0, 30), A.Y); local g = make(f, S(1, 0, 0.5, 0), Z, A.Y); a = make(g, S(1, 0, 2, 0))
	s = s .. " || chainInParent " .. h(f) .. " " .. h(g) .. " " .. h(a); p:Destroy()
	return s
end)
emit("DONE")
