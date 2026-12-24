-- Real-client probe: TextScaled turning TextWrapped on, what bounds automatic text, layouts that arrange nothing.
-- No :Connect, no HttpGet, no endless yields.
local NAME = "gui9.txt"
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
local function frame(parent, w, h, x, y)
	local f = Instance.new("Frame"); f.Size = S(0, w or 100, 0, h or 50); f.Position = S(0, x or 0, 0, y or 0); f.Parent = parent
	return f
end
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
-- scaled: nil leaves TextScaled alone; wrapped: nil leaves TextWrapped alone.
local function tl(parent, w, h, text, scaled, wrapped, auto, class)
	local t = Instance.new(class or "TextLabel")
	t.Size = S(0, w, 0, h); t.Position = S(0, 0, 0, 0)
	t.Text = text or "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans
	if scaled ~= nil then t.TextScaled = scaled end
	if wrapped ~= nil then t.TextWrapped = wrapped end
	t.AutomaticSize = auto or A.None
	t.Parent = parent
	return t
end
local function info(t) return tostring(t.AbsoluteSize) .. " b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits) end
local function flags(t) return "scaled=" .. tostring(t.TextScaled) .. " wrapped=" .. tostring(t.TextWrapped) .. " wrap=" .. tostring(t.TextWrap) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
try("W1.scaledSetsWrapped", function()
	local t = Instance.new("TextLabel")
	local s = "new " .. flags(t)
	t.TextScaled = true; s = s .. " / scaled=true " .. flags(t)
	t.TextScaled = false; s = s .. " / scaled=false " .. flags(t)
	t.TextWrapped = false; s = s .. " / wrapped=false " .. flags(t)
	t.TextScaled = true; s = s .. " / scaled=true " .. flags(t)
	t.TextWrapped = false; s = s .. " / wrapped=false " .. flags(t)
	t.TextScaled = true; s = s .. " / scaled=true again " .. flags(t)
	t.TextScaled = false; t.TextScaled = true; s = s .. " / off on " .. flags(t)
	t.TextWrap = false; s = s .. " / wrap=false " .. flags(t)
	return s
end)
try("W2.classesAndClone", function()
	local b = Instance.new("TextButton"); b.TextScaled = true
	local x = Instance.new("TextBox"); x.TextScaled = true
	local t = Instance.new("TextLabel"); t.TextScaled = true; t.TextWrapped = false
	local c = t:Clone()
	local u = Instance.new("TextLabel"); u.Parent = sg; u.TextWrapped = false; u.TextScaled = true
	local s = "button " .. flags(b) .. " / box " .. flags(x) .. " / clone " .. flags(c) .. " / parented " .. flags(u)
	u:Destroy(); return s
end)
-- What bounds text on an automatic axis. Frame 120x90 at 0, 0.
local function inFrame(name, w, h, scaled, wrapped, set)
	try(name, function()
		local f = frame(sg, w, h)
		if set then set(f) end
		local parts = {}
		for _, text in ipairs({ "Hello", LONG }) do
			local xy = tl(f, 0, 0, text, scaled, wrapped, A.XY); local x = tl(f, 0, 30, text, scaled, wrapped, A.X); local y = tl(f, 100, 0, text, scaled, wrapped, A.Y)
			table.insert(parts, "XY " .. info(xy) .. " / X " .. info(x) .. " / Y " .. info(y))
			xy:Destroy(); x:Destroy(); y:Destroy()
		end
		f:Destroy(); return table.concat(parts, " // ")
	end)
end
inFrame("X1.plainWrapped120x90", 120, 90, false, true)
inFrame("X2.scaledWrapped120x90", 120, 90, true, true)
inFrame("X3.scaledWrapped300x200", 300, 200, true, true)
inFrame("X4.scaledWrappedPadded", 300, 200, true, true, function(f) local p = Instance.new("UIPadding", f); p.PaddingLeft = UDim.new(0, 50); p.PaddingTop = UDim.new(0, 40) end)
inFrame("X5.scaledWrappedParentScale", 300, 200, true, true, function(f) Instance.new("UIScale", f).Scale = 2 end)
inFrame("X6.plainNoWrap120x90", 120, 90, false, false)
try("X7.nested", function()
	local a = frame(sg, 300, 200)
	local b = Instance.new("Frame"); b.Size = S(0, 0, 0, 0); b.AutomaticSize = A.XY; b.Parent = a
	local t = tl(b, 0, 0, LONG, true, true, A.XY)
	local s = "autoXY " .. rect(b) .. " " .. info(t)
	b.AutomaticSize = A.X; b.Size = S(0, 0, 0, 40); s = s .. " / autoX h40 " .. rect(b) .. " " .. info(t)
	b.AutomaticSize = A.Y; b.Size = S(0, 150, 0, 0); s = s .. " / autoY w150 " .. rect(b) .. " " .. info(t)
	b.AutomaticSize = A.None; b.Size = S(0, 150, 0, 40); s = s .. " / fixed 150x40 " .. rect(b) .. " " .. info(t)
	a:Destroy(); return s
end)
try("X8.ownLimits", function()
	local f = frame(sg, 300, 200)
	local t = tl(f, 0, 0, "Hello", true, true, A.XY); local c = Instance.new("UISizeConstraint", t); c.MaxSize = V(150, 60)
	local s = "max150x60 " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "Hello", true, true, A.XY); c = Instance.new("UISizeConstraint", t); c.MinSize = V(250, 150)
	s = s .. " / min250x150 " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "Hello", true, true, A.XY); c = Instance.new("UITextSizeConstraint", t); c.MaxTextSize = 40
	s = s .. " / maxText40 " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "Hello", true, true, A.XY); local p = Instance.new("UIPadding", t); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
	s = s .. " / padded " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "<b>Hello</b>", true, true, A.XY); t.RichText = true
	s = s .. " / rich " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "", true, true, A.XY); s = s .. " / empty " .. info(t); t:Destroy()
	t = tl(f, 0, 0, "", false, false, A.XY); s = s .. " / emptyPlain " .. info(t); t:Destroy()
	t = tl(f, 40, 20, "Hello", true, true, A.XY); t.AnchorPoint = V(0.5, 0.5); t.Position = S(0.5, 0, 0.5, 0)
	s = s .. " / anchored " .. rect(t); t:Destroy()
	t = tl(f, 400, 300, "Hello", true, true, A.XY); s = s .. " / bigger than parent " .. info(t); t:Destroy()
	f:Destroy(); return s
end)
try("X9.inLists", function()
	local f = frame(sg, 200, 200); local l = Instance.new("UIListLayout", f)
	local a = tl(f, 0, 0, LONG, true, true, A.Y); a.Size = S(1, 0, 0, 0); a.Name = "a"
	local b = tl(f, 0, 0, LONG, true, true, A.Y); b.Size = S(1, 0, 0, 0); b.Name = "b"
	local s = tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " b=" .. tostring(a.TextBounds) .. " / " .. rect(b) .. " b=" .. tostring(b.TextBounds)
	f:Destroy()
	f = frame(sg, 200, 200); l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
	a = tl(f, 0, 30, "Hello", true, true, A.X); a.Name = "a"; b = tl(f, 0, 0, "Hello", true, true, A.XY); b.Name = "b"
	s = s .. " // " .. tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b)
	f:Destroy(); return s
end)
try("X10.fits", function()
	local f = frame(sg, 300, 200)
	local function fits(w, h, text, scaled, wrapped, auto) local t = tl(f, w, h, text, scaled, wrapped, auto); local s = info(t); t:Destroy(); return s end
	local s = "X h5 wrapped " .. fits(0, 5, "Hello world", false, true, A.X) .. " / X h5 " .. fits(0, 5, "Hello world", false, false, A.X) .. " / Y w20 " .. fits(20, 0, "Hello world", false, false, A.Y)
		.. " / Y w20 wrapped " .. fits(20, 0, "Hello world", false, true, A.Y) .. " / none 200x5 " .. fits(200, 5, "Hello world", false, false) .. " / XY max h5 " .. (function()
			local t = tl(f, 0, 0, "Hello world", false, false, A.XY); local c = Instance.new("UISizeConstraint", t); c.MaxSize = V(1000, 5); local r = info(t); t:Destroy(); return r end)()
	f:Destroy(); return s
end)
-- Layouts that arrange nothing.
try("P1.empty", function()
	local f = frame(sg, 200, 120)
	local function content(class, set) local l = Instance.new(class); if set then set(l) end; l.Parent = f; local s = tostring(l.AbsoluteContentSize); l:Destroy(); return s end
	local s = "page " .. content("UIPageLayout") .. " / pageVertical " .. content("UIPageLayout", function(l) l.FillDirection = Enum.FillDirection.Vertical end)
		.. " / pagePadded " .. content("UIPageLayout", function(l) l.Padding = UDim.new(0, 9) end) .. " / list " .. content("UIListLayout") .. " / grid " .. content("UIGridLayout") .. " / table " .. content("UITableLayout")
	local p = Instance.new("UIPadding", f); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
	s = s .. " / pageInPadded " .. content("UIPageLayout")
	f:Destroy(); return s
end)
try("P2.threeLayouts", function()
	local f = frame(sg, 200, 200, 10, 20)
	local l = Instance.new("UIListLayout", f); local g = Instance.new("UIGridLayout", f); g.CellSize = S(0, 50, 0, 20); local p = Instance.new("UIPageLayout", f); local t = Instance.new("UITableLayout", f)
	local a = frame(f, 10, 30); local b = frame(f, 10, 30)
	local function all() return "list " .. tostring(l.AbsoluteContentSize) .. " grid " .. tostring(g.AbsoluteContentSize) .. " cells " .. tostring(g.AbsoluteCellCount) .. " " .. tostring(g.AbsoluteCellSize) .. " page " .. tostring(p.AbsoluteContentSize) .. " table " .. tostring(t.AbsoluteContentSize) .. " a " .. rect(a) .. " b " .. rect(b) end
	local s = all()
	l.Parent = nil; s = s .. " / list out: " .. all()
	l.Parent = f; s = s .. " / list back: " .. all()
	g:Destroy(); s = s .. " / grid gone: " .. all()
	p:Destroy(); s = s .. " / page gone: " .. all()
	f:Destroy(); return s
end)
try("P3.layoutInScreenGui", function()
	local g = Instance.new("ScreenGui"); g.IgnoreGuiInset = true; g.Parent = hui
	local l = Instance.new("UIListLayout", g); local p = Instance.new("UIPadding", g); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
	local a = frame(g, 10, 20, 3, 4); local b = frame(g, 10, 30, 3, 4); local c = frame(g, 0, 0); c.Size = S(1, 0, 1, 0)
	local s = tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(c)
	g:Destroy(); return s
end)
try("P4.layoutInFolder", function()
	local f = frame(sg, 200, 200, 10, 20); local d = Instance.new("Folder", f)
	local l = Instance.new("UIListLayout", d); local a = frame(d, 10, 20, 3, 4); local b = frame(d, 10, 30, 3, 4)
	local s = "in folder: " .. tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b)
	l.Parent = f; local c = frame(f, 10, 40, 3, 4)
	s = s .. " // list in frame: " .. tostring(l.AbsoluteContentSize) .. " / " .. rect(a) .. " / " .. rect(b) .. " / " .. rect(c)
	f:Destroy(); return s
end)
sg:Destroy()
emit("DONE")
