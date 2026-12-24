-- Real-client probe: ScrollingFrame.AutomaticCanvasSize and AutomaticSize with children sized by scale.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui14.txt"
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
local function scroll(w, h, auto, canvas, thickness)
	local sf = Instance.new("ScrollingFrame"); sf.Size = S(0, w, 0, h); sf.Position = S(0, 100, 0, 100)
	sf.CanvasSize = canvas or S(0, 0, 0, 0); sf.AutomaticCanvasSize = auto or A.None; sf.ScrollBarThickness = thickness or 10
	sf.Parent = sg
	return sf
end
local function kid(parent, size, class, name)
	local c = Instance.new(class or "Frame"); c.Size = size
	if name then c.Name = name end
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
local function sfinfo(sf) return "win=" .. tostring(sf.AbsoluteWindowSize) .. " canvas=" .. tostring(sf.AbsoluteCanvasSize) .. " pos=" .. tostring(sf.CanvasPosition) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
-- A: the shape found in a game: automatic canvas, a vertical list, children with scale heights.
try("A1.listOfScaled", function()
	local sf = scroll(378, 166, A.Y)
	local l = list(sf, 3)
	local a = kid(sf, S(0.9, 0, 0.21, 0), "TextLabel"); local b = kid(sf, S(0.95, 0, 0.68, 0), "TextLabel"); local c = kid(sf, S(1, 0, 0, 1))
	local s = sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(c)
	local d = kid(sf, S(0.9, 0, 0.21, 0), "TextLabel"); local e = kid(sf, S(0.95, 0, 0.34, 0), "TextLabel"); local f = kid(sf, S(1, 0, 0, 1))
	s = s .. " || six " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(d) .. " | " .. rect(e) .. " | " .. rect(f)
	sf.CanvasPosition = V(0, 1e6); s = s .. " || scrolled " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(f)
	sf:Destroy(); return s
end)
try("A2.afterFrames", function()
	local sf = scroll(378, 166, A.Y)
	local l = list(sf, 3)
	local a = kid(sf, S(0.9, 0, 0.21, 0)); local b = kid(sf, S(0.95, 0, 0.68, 0)); local c = kid(sf, S(1, 0, 0, 1)); local d = kid(sf, S(0.9, 0, 0.5, 0))
	local s = sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(d)
	task.wait(0.3)
	s = s .. " || later " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(d)
	sf:Destroy(); return s
end)
try("A3.noList", function()
	local sf = scroll(378, 166, A.Y)
	local a = kid(sf, S(0.5, 0, 2, 0)); local s = "tall2 " .. sfinfo(sf) .. " | " .. rect(a)
	local b = kid(sf, S(0.5, 0, 0.5, 0)); b.Position = S(0, 0, 3, 0); s = s .. " || at3 " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b)
	local c = kid(sf, S(0, 50, 0, 1000)); s = s .. " || offset1000 " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(c)
	sf:Destroy(); return s
end)
try("A4.bothAxes", function()
	local sf = scroll(378, 166, A.XY)
	local a = kid(sf, S(2, 0, 3, 0)); local s = sfinfo(sf) .. " | " .. rect(a)
	local b = kid(sf, S(0, 900, 0, 20)); s = s .. " || wide900 " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b)
	sf:Destroy()
	sf = scroll(378, 166, A.X); a = kid(sf, S(2, 0, 3, 0)); s = s .. " || X only " .. sfinfo(sf) .. " | " .. rect(a)
	sf:Destroy(); return s
end)
try("A5.withCanvasSize", function()
	local sf = scroll(378, 166, A.Y, S(0, 0, 2, 0))
	local a = kid(sf, S(1, 0, 0.5, 0)); local s = "canvas2 " .. sfinfo(sf) .. " | " .. rect(a)
	local b = kid(sf, S(0, 50, 0, 1000)); s = s .. " || offset1000 " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b)
	sf:Destroy()
	sf = scroll(378, 166, A.Y, S(0, 0, 0, 500)); a = kid(sf, S(1, 0, 0.5, 0)); s = s .. " || canvas500px " .. sfinfo(sf) .. " | " .. rect(a)
	b = kid(sf, S(1, 0, 1.5, 0)); b.Position = S(0, 0, 0.5, 0); s = s .. " || plus1.5 " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b)
	sf:Destroy()
	sf = scroll(378, 166, A.None, S(0, 0, 0, 0)); a = kid(sf, S(1, 0, 0.5, 0)); b = kid(sf, S(1, 0, 3, 0)); s = s .. " || none " .. sfinfo(sf) .. " | " .. rect(a) .. " | " .. rect(b)
	sf:Destroy()
	sf = scroll(378, 166, A.None, S(0, 0, 3, 0)); a = kid(sf, S(1, 0, 0.5, 0)); s = s .. " || none canvas3 " .. sfinfo(sf) .. " | " .. rect(a)
	sf:Destroy(); return s
end)
try("A6.offsetsAndPadding", function()
	local sf = scroll(378, 166, A.Y)
	local l = list(sf, 3)
	local items = {}
	for i = 1, 5 do items[i] = kid(sf, S(1, 0, 0, 100)) end
	local s = sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(items[5])
	local p = Instance.new("UIPadding"); p.PaddingTop = UDim.new(0, 7); p.PaddingBottom = UDim.new(0, 11); p.PaddingLeft = UDim.new(0, 5); p.Parent = sf
	s = s .. " || padded " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(items[1]) .. " | " .. rect(items[5])
	local x = kid(sf, S(1, 0, 0.5, 0)); s = s .. " || plus half " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(x)
	sf:Destroy(); return s
end)
try("A7.insetsAndDirection", function()
	local function one(dir, inset, auto)
		local sf = scroll(378, 166, auto or A.Y); sf.ScrollingDirection = dir
		if inset then sf.VerticalScrollBarInset = inset end
		local a = kid(sf, S(1, 0, 3, 0)); local s = sfinfo(sf) .. " | " .. rect(a); sf:Destroy(); return s
	end
	local D, I = Enum.ScrollingDirection, Enum.ScrollBarInset
	return "Y " .. one(D.Y) .. " || X " .. one(D.X) .. " || XY " .. one(D.XY) .. " || Y always " .. one(D.Y, I.Always) .. " || Y scrollbar " .. one(D.Y, I.ScrollBar) .. " || XY auto XY always " .. one(D.XY, I.Always, A.XY)
end)
try("A8.textAndAutomaticChildren", function()
	local sf = scroll(378, 166, A.Y)
	local l = list(sf, 3)
	local t = kid(sf, S(1, 0, 0, 0), "TextLabel"); t.AutomaticSize = A.Y; t.TextWrapped = true; t.Text = string.rep("Hello there this is a longer line of text for the label ", 6)
	local s = sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(t) .. " b=" .. tostring(t.TextBounds)
	local u = kid(sf, S(0.9, 0, 0.5, 0), "TextLabel"); u.TextScaled = true
	s = s .. " || scaled half " .. sfinfo(sf) .. " | " .. rect(u) .. " b=" .. tostring(u.TextBounds)
	sf:Destroy(); return s
end)
try("A9.gridAndHorizontal", function()
	local sf = scroll(378, 166, A.Y)
	local g = Instance.new("UIGridLayout"); g.CellSize = S(0.5, -5, 0.5, 0); g.CellPadding = S(0, 5, 0, 5); g.Parent = sf
	local items = {}
	for i = 1, 7 do items[i] = kid(sf, S(0, 10, 0, 10)) end
	local s = "grid " .. sfinfo(sf) .. " content=" .. tostring(g.AbsoluteContentSize) .. " cell=" .. tostring(g.AbsoluteCellSize) .. " | " .. rect(items[1]) .. " | " .. rect(items[7])
	sf:Destroy()
	sf = scroll(378, 166, A.X); local l = list(sf, 3, Enum.FillDirection.Horizontal)
	local a = kid(sf, S(0.5, 0, 1, 0)); local b = kid(sf, S(0.75, 0, 0.5, 0)); local c = kid(sf, S(0, 300, 0, 20))
	s = s .. " || horizontal " .. sfinfo(sf) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(c)
	sf:Destroy(); return s
end)
-- B: the same question for a plain frame that sizes itself.
try("B1.automaticFrame", function()
	local f = Instance.new("Frame"); f.Size = S(0, 200, 0, 100); f.Position = S(0, 100, 0, 100); f.AutomaticSize = A.Y; f.Parent = sg
	local l = list(f, 3)
	local a = kid(f, S(1, 0, 0.5, 0)); local b = kid(f, S(0.5, 0, 0.75, 0)); local c = kid(f, S(1, 0, 0, 30))
	local s = rect(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(c)
	f.Size = S(0, 200, 0, 0); s = s .. " || base0 " .. rect(f) .. " content=" .. tostring(l.AbsoluteContentSize) .. " | " .. rect(a) .. " | " .. rect(b) .. " | " .. rect(c)
	f:Destroy()
	f = Instance.new("Frame"); f.Size = S(0, 200, 0, 100); f.Position = S(0, 100, 0, 100); f.AutomaticSize = A.XY; f.Parent = sg
	a = kid(f, S(1.5, 0, 2, 0)); s = s .. " || no list " .. rect(f) .. " | " .. rect(a)
	b = kid(f, S(0, 500, 0, 20)); s = s .. " || plus 500px " .. rect(f) .. " | " .. rect(a) .. " | " .. rect(b)
	f:Destroy(); return s
end)
try("B2.canvasPositionClamp", function()
	local sf = scroll(378, 166, A.None, S(0, 0, 0, 1000))
	local s = sfinfo(sf)
	sf.CanvasPosition = V(50, 5000); s = s .. " || set 50,5000 " .. sfinfo(sf)
	sf.CanvasPosition = V(-10, -10); s = s .. " || set -10 " .. sfinfo(sf)
	sf.CanvasSize = S(0, 0, 0, 100); sf.CanvasPosition = V(0, 400); s = s .. " || small canvas " .. sfinfo(sf)
	sf.AutomaticCanvasSize = A.Y; local a = kid(sf, S(1, 0, 0, 700)); sf.CanvasPosition = V(0, 5000); s = s .. " || auto 700 " .. sfinfo(sf) .. " | " .. rect(a)
	sf:Destroy(); return s
end)
emit("DONE")
