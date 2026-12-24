-- Real-client probe: TextScaled, with and without TextWrapped and AutomaticSize.
-- No :Connect, no HttpGet, no endless yields.
local NAME = "gui7.txt"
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
local A = Enum.AutomaticSize
local LONG = "Hello there this is a longer line of text for the label"
local THREE = "Line one\nLine two\nLine three"
local function tl(w, h, text, wrapped, auto, parent, class)
	local t = Instance.new(class or "TextLabel")
	t.Size = S(0, w, 0, h); t.Position = S(0, 0, 0, 0)
	t.Text = text or "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans
	t.TextScaled = true; t.TextWrapped = wrapped or false
	t.AutomaticSize = auto or A.None
	t.Parent = parent or sg
	return t
end
local function info(t)
	return tostring(t.AbsoluteSize) .. " b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits)
end
local function boxes(text, wrapped, list)
	local parts = {}
	for _, wh in ipairs(list) do
		local t = tl(wh[1], wh[2], text, wrapped)
		table.insert(parts, wh[1] .. "x" .. wh[2] .. ": b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits))
		t:Destroy()
	end
	return table.concat(parts, " | ")
end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
try("S1.boundsFirst", function() local t = tl(200, 50); local b = tostring(t.TextBounds); local s = b .. " then " .. info(t); t:Destroy(); return s end)
local ONE = { { 200, 50 }, { 200, 20 }, { 200, 10 }, { 200, 5 }, { 200, 0 }, { 40, 50 }, { 20, 50 }, { 5, 50 }, { 0, 50 }, { 200, 150 }, { 1000, 400 }, { 89, 50 }, { 88, 50 } }
try("S2.helloNoWrap", function() return boxes("Hello", false, ONE) end)
try("S3.helloWrap", function() return boxes("Hello", true, ONE) end)
local MULTI = { { 200, 20 }, { 200, 27 }, { 200, 42 }, { 200, 45 }, { 200, 60 }, { 200, 300 }, { 30, 300 }, { 1000, 600 } }
try("S4.threeNoWrap", function() return boxes(THREE, false, MULTI) end)
try("S5.threeWrap", function() return boxes(THREE, true, MULTI) end)
local LONGB = { { 200, 50 }, { 200, 200 }, { 60, 200 }, { 1000, 50 }, { 1000, 600 }, { 400, 100 } }
try("S6.longNoWrap", function() return boxes(LONG, false, LONGB) end)
try("S7.longWrap", function() return boxes(LONG, true, LONGB) end)
try("S8.afterFrame", function()
	local a = tl(200, 20, THREE, false); local b = tl(200, 50, "Hello", false); local c = tl(200, 20, THREE, true)
	local s = info(a) .. " / " .. info(b) .. " / " .. info(c)
	task.wait(); task.wait()
	s = s .. " // " .. info(a) .. " / " .. info(b) .. " / " .. info(c)
	a:Destroy(); b:Destroy(); c:Destroy()
	return s
end)
try("S9.toggle", function()
	local t = tl(200, 50); t.TextScaled = false
	local s = info(t)
	t.TextScaled = true; s = s .. " / on " .. info(t)
	t.TextSize = 30; s = s .. " / size30 " .. info(t) .. " ts=" .. tostring(t.TextSize)
	t.TextScaled = false; s = s .. " / off " .. info(t)
	t.Text = THREE; t.TextScaled = true; t.Size = S(0, 200, 0, 20); s = s .. " / three " .. info(t)
	t.TextSize = 8; s = s .. " / size8 " .. info(t)
	t.TextSize = 100; s = s .. " / size100 " .. info(t)
	t:Destroy(); return s
end)
try("S10.constraint", function()
	local function with(w, h, text, wrapped, min, max)
		local t = tl(w, h, text, wrapped); local c = Instance.new("UITextSizeConstraint")
		if max then c.MaxTextSize = max end
		if min then c.MinTextSize = min end
		c.Parent = t
		local s = "min" .. tostring(c.MinTextSize) .. " max" .. tostring(c.MaxTextSize) .. " " .. info(t); t:Destroy(); return s
	end
	return with(200, 50, "Hello", false, nil, 20) .. " | " .. with(200, 50, "Hello", false, 30, nil) .. " | " .. with(200, 20, "Hello", false, 30, nil) .. " | " .. with(200, 20, "Hello", true, 30, nil)
		.. " | " .. with(200, 50, "Hello", false, 40, 20) .. " | " .. with(200, 50, "Hello", false, nil, 200) .. " | " .. with(1000, 400, "Hello", false, nil, 200) .. " | " .. with(200, 50, "Hello", false, 0, 0)
end)
try("S11.classes", function()
	local a = tl(200, 50, "Hello", false, nil, nil, "TextButton"); local b = tl(200, 50, "Hello", false, nil, nil, "TextBox")
	local r = tl(200, 50, "<b>Hello</b>", false); r.RichText = true
	local e = tl(200, 50, "", false)
	local s = info(a) .. " / " .. info(b) .. " / rich " .. info(r) .. " / empty " .. info(e)
	a:Destroy(); b:Destroy(); r:Destroy(); e:Destroy(); return s
end)
try("S12.underScale", function()
	local f = Instance.new("Frame"); f.Size = S(0, 400, 0, 400); f.Parent = sg
	Instance.new("UIScale", f).Scale = 2
	local t = tl(200, 50, "Hello", false, nil, f); local u = tl(200, 50, "Hello", false, A.XY, f)
	local s = info(t) .. " / " .. info(u); f:Destroy(); return s
end)
-- AutomaticSize: what bounds the free axis?
try("S13.autoInFrame", function()
	local f = Instance.new("Frame"); f.Size = S(0, 300, 0, 400); f.Parent = sg
	local y = tl(200, 0, LONG, false, A.Y, f); local x = tl(0, 50, LONG, false, A.X, f); local xy = tl(0, 0, LONG, false, A.XY, f)
	local s = "Y " .. info(y) .. " / X " .. info(x) .. " / XY " .. info(xy); f:Destroy(); return s
end)
try("S14.autoInSmallFrame", function()
	local f = Instance.new("Frame"); f.Size = S(0, 120, 0, 90); f.Parent = sg
	local y = tl(100, 0, LONG, false, A.Y, f); local h = tl(100, 0, "Hello", false, A.Y, f); local x = tl(0, 30, "Hello", false, A.X, f); local xy = tl(0, 0, "Hello", false, A.XY, f)
	local s = "Y " .. info(y) .. " / helloY " .. info(h) .. " / X " .. info(x) .. " / XY " .. info(xy); f:Destroy(); return s
end)
try("S15.autoInScreen", function()
	local y = tl(200, 0, LONG, false, A.Y); local x = tl(0, 50, LONG, false, A.X); local xy = tl(0, 0, LONG, false, A.XY); local w = tl(0, 0, LONG, true, A.XY)
	local s = "Y " .. info(y) .. " / X " .. info(x) .. " / XY " .. info(xy) .. " / XYwrapped " .. info(w); y:Destroy(); x:Destroy(); xy:Destroy(); w:Destroy(); return s
end)
try("S16.autoWidths", function()
	local parts = {}
	for _, w in ipairs({ 20, 60, 100, 200, 400, 900 }) do
		local t = tl(w, 0, LONG, false, A.Y); table.insert(parts, w .. ": " .. info(t)); t:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("S17.autoHeights", function()
	local parts = {}
	for _, h in ipairs({ 5, 20, 60, 100, 150 }) do
		local t = tl(0, h, "Hello world", false, A.X); table.insert(parts, h .. ": " .. info(t)); t:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("S18.autoPaddingAndMax", function()
	local t = tl(0, 0, "Hello", false, A.XY); local p = Instance.new("UIPadding", t); p.PaddingLeft = UDim.new(0, 10); p.PaddingTop = UDim.new(0, 7)
	local s = "padded " .. info(t); t:Destroy()
	t = tl(0, 0, "Hello", false, A.XY); local c = Instance.new("UISizeConstraint", t); c.MaxSize = Vector2.new(150, 60)
	s = s .. " / max150x60 " .. info(t); t:Destroy()
	t = tl(0, 0, "Hello", false, A.XY); c = Instance.new("UITextSizeConstraint", t); c.MaxTextSize = 40
	s = s .. " / maxText40 " .. info(t); t:Destroy()
	t = tl(200, 0, "Hello", true, A.Y); s = s .. " / wrappedY " .. info(t); t:Destroy()
	t = tl(200, 30, THREE, false, A.XY); s = s .. " / threeXY " .. info(t); t:Destroy()
	t = tl(200, 30, THREE, false, A.Y); s = s .. " / threeY " .. info(t); t:Destroy()
	return s
end)
try("S19.plainAuto", function()
	local function plain(w, h, text, wrapped, auto)
		local t = tl(w, h, text, wrapped, auto); t.TextScaled = false; local s = info(t); t:Destroy(); return s
	end
	return "Y60 " .. plain(60, 0, "Hello world this wraps", true, A.Y) .. " / XY " .. plain(0, 0, LONG, true, A.XY) .. " / X " .. plain(0, 20, LONG, false, A.X) .. " / Ynowrap " .. plain(60, 0, "Hello world this wraps", false, A.Y)
end)
try("S20.scaledInList", function()
	local f = Instance.new("Frame"); f.Size = S(0, 200, 0, 200); f.Parent = sg
	local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal
	local a = tl(0, 30, "Hello", false, A.X, f); local b = tl(50, 0, "Hello", false, A.Y, f)
	local s = tostring(l.AbsoluteContentSize) .. " / " .. info(a) .. " / " .. info(b); f:Destroy(); return s
end)
sg:Destroy()
emit("DONE")
