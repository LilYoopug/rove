-- Real-client probe: TextScaled under UIScale with a fixed size, table layout axis link, recursive find order,
-- SetCustomSortFunction, deeper automatic text rooms, flex rounding, text in boxes too small for it.
-- Objects are kept in locals (no .Parent reads). No :Connect, no HttpGet, no endless yields.
local NAME = "gui11.txt"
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
local function tl(parent, size, text, scaled, auto, class)
	local t = Instance.new(class or "TextLabel")
	t.Size = size; t.Position = S(0, 0, 0, 0)
	t.Text = text or "Hello"; t.TextSize = 14; t.Font = Enum.Font.SourceSans
	if scaled then t.TextScaled = true end
	t.AutomaticSize = auto or A.None
	t.Parent = parent
	return t
end
local function info(t) return tostring(t.AbsoluteSize) .. " b=" .. tostring(t.TextBounds) .. " f=" .. tostring(t.TextFits) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))

-- U: a label that fills a frame under a UIScale.
local function scaledIn(w, h, scale, set, text, own)
	local f = frame(sg, w, h)
	local t = tl(f, S(1, 0, 1, 0), text, true)
	local u = Instance.new("UIScale"); u.Scale = scale; u.Parent = own and t or f
	if set then set(t) end
	local s = info(t)
	f:Destroy()
	return s
end
local function maxText(n, min) return function(t) local c = Instance.new("UITextSizeConstraint"); c.MaxTextSize = n; if min then c.MinTextSize = min end; c.Parent = t end end
try("U1.scale2", function() return scaledIn(300, 200, 2) end)
try("U1.scale2long", function() return scaledIn(300, 200, 2, nil, LONG) end)
try("U2.scale2max40", function() return scaledIn(300, 200, 2, maxText(40)) end)
try("U2.scale2max100", function() return scaledIn(300, 200, 2, maxText(100)) end)
try("U3.scaleHalf", function() return scaledIn(1000, 600, 0.5) end)
try("U3.scaleHalfMax40", function() return scaledIn(1000, 600, 0.5, maxText(40)) end)
try("U4.scale2min30", function()
	local f = frame(sg, 300, 200); local u = Instance.new("UIScale", f); u.Scale = 2
	local t = tl(f, S(0, 20, 0, 10), "Hello", true); maxText(100, 30)(t)
	local s = info(t); f:Destroy(); return s
end)
try("U4.noScaleMin30", function()
	local f = frame(sg, 300, 200)
	local t = tl(f, S(0, 40, 0, 20), "Hello", true); maxText(100, 30)(t)
	local s = info(t); f:Destroy(); return s
end)
try("U5.ownScale2", function() return scaledIn(300, 200, 2, nil, nil, true) end)
try("U6.plainMax10", function()
	local parts = {}
	for _, scale in ipairs({ 1, 2, 0.5 }) do
		local f = frame(sg, 300, 200); local u = Instance.new("UIScale", f); u.Scale = scale
		local t = tl(f, S(1, 0, 1, 0), "Hello"); maxText(10)(t)
		local t2 = tl(f, S(1, 0, 1, 0), "Hello"); t2.TextSize = 30; maxText(100, 20)(t2); t2.TextSize = 5
		table.insert(parts, scale .. ": max10 " .. info(t) .. " min20 " .. info(t2))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("U7.richScale2", function() return scaledIn(300, 200, 2, function(t) t.RichText = true; t.Text = "<b>Hello</b>" end) end)
try("U8.scale3small", function() return scaledIn(40, 20, 3) end)

-- L: UITableLayout FillDirection and MajorAxis.
try("L1.tableAxes", function()
	local t = Instance.new("UITableLayout")
	local s = tostring(t.FillDirection) .. " " .. tostring(t.MajorAxis)
	t.MajorAxis = Enum.TableMajorAxis.ColumnMajor; s = s .. " / major column: " .. tostring(t.FillDirection) .. " " .. tostring(t.MajorAxis)
	t.FillDirection = Enum.FillDirection.Vertical; s = s .. " / fill vertical: " .. tostring(t.FillDirection) .. " " .. tostring(t.MajorAxis)
	t.FillDirection = Enum.FillDirection.Horizontal; s = s .. " / fill horizontal: " .. tostring(t.FillDirection) .. " " .. tostring(t.MajorAxis)
	t.MajorAxis = Enum.TableMajorAxis.RowMajor; s = s .. " / major row: " .. tostring(t.FillDirection) .. " " .. tostring(t.MajorAxis)
	return s
end)

-- F: which descendant a recursive find gives.
local function make(class, name, parent) local i = Instance.new(class); i.Name = name; i.Parent = parent; return i end
local function path(x, root)
	if not x then return "nil" end
	local names = {}
	while x and x ~= root do table.insert(names, 1, x.Name); x = x.Parent end
	return table.concat(names, ".")
end
try("F1.findOrder", function()
	local root = Instance.new("Folder")
	local a = make("Folder", "a", root); make("Frame", "t", a); make("Frame", "t", root)
	local s = "deeper first child: " .. path(root:FindFirstChild("t", true), root) .. " isA " .. path(root:FindFirstChildWhichIsA("Frame", true), root)
	local root2 = Instance.new("Folder")
	local a2 = make("Folder", "a", root2); local a21 = make("Folder", "a1", a2); make("Frame", "t", a21)
	local b2 = make("Folder", "b", root2); make("Frame", "t", b2)
	s = s .. " / deep before shallow: " .. path(root2:FindFirstChild("t", true), root2) .. " isA " .. path(root2:FindFirstChildWhichIsA("Frame", true), root2) .. " ofClass " .. path(root2:FindFirstChildOfClass("Frame"), root2)
	local root3 = Instance.new("Folder"); root3.Name = "t"
	local x3 = make("Folder", "x", root3); make("Folder", "t", x3)
	s = s .. " / self named: " .. path(root3:FindFirstChild("t", true), root3)
	return s
end)
try("F2.findDescendant", function()
	local root = Instance.new("Folder"); make("Folder", "t", root)
	local ok, e = pcall(function() return root:FindFirstDescendant("t") end)
	return tostring(ok) .. " " .. tostring(e)
end)
try("F3.descendantsAfterMoves", function()
	local root = Instance.new("Folder")
	local a = make("Folder", "a", root); local b = make("Folder", "b", root); local c = make("Folder", "c", root)
	make("Folder", "a1", a); make("Folder", "b1", b); make("Folder", "c1", c)
	a.Parent = nil; a.Parent = root
	local names = {}
	for i, d in ipairs(root:GetDescendants()) do names[i] = d.Name end
	return table.concat(names, " ")
end)

-- C: SetCustomSortFunction. Items are made b, a, c; LayoutOrder a 1, c 2, b 3.
local function order(items)
	local list = table.clone(items)
	table.sort(list, function(p, q) local a, b = p.AbsolutePosition, q.AbsolutePosition; if a.Y ~= b.Y then return a.Y < b.Y end return a.X < b.X end)
	local names = {}
	for i, x in ipairs(list) do names[i] = x.Name end
	return table.concat(names, "")
end
local ORDERS = { b = 3, a = 1, c = 2 }
local function sorted(before)
	local f = frame(sg, 200, 200); local l = Instance.new("UIListLayout", f)
	local items = {}
	for i, n in ipairs({ "b", "a", "c" }) do local x = frame(f, 10, 10 * i, 0, 0, n); x.LayoutOrder = ORDERS[n]; items[i] = x end
	if before then before(l, items) end
	return f, l, items
end
try("C1.customUnread", function()
	local f, l, items = sorted()
	l.SortOrder = Enum.SortOrder.Custom
	local s = order(items); f:Destroy(); return s
end)
try("C2.customAfterRead", function()
	local f, l, items = sorted()
	local s = order(items)
	l.SortOrder = Enum.SortOrder.Custom
	s = s .. " -> " .. order(items); f:Destroy(); return s
end)
local function withCallback(name, callback, read)
	try(name, function()
		local f, l, items = sorted()
		local s = ""
		if read then s = order(items) .. " " end
		l.SortOrder = Enum.SortOrder.Custom
		local calls, seen = 0, {}
		local ok, e = pcall(function()
			l:SetCustomSortFunction(function(a, b)
				calls += 1
				if calls <= 4 then table.insert(seen, typeof(a) .. "," .. typeof(b) .. (select("#", a, b) == 2 and "" or "?")) end
				return callback(a, b)
			end)
		end)
		s = s .. tostring(ok) .. " " .. tostring(e) .. " calls " .. calls .. " [" .. table.concat(seen, " ") .. "] -> " .. order(items) .. " calls " .. calls
		local ok2, e2 = pcall(function() l:ApplyLayout() end)
		s = s .. " apply=" .. tostring(ok2) .. " " .. tostring(e2) .. " -> " .. order(items) .. " calls " .. calls
		local ok3, e3 = pcall(function() l:SetCustomSortFunction(nil) end)
		s = s .. " nil=" .. tostring(ok3) .. " " .. tostring(e3) .. " -> " .. order(items) .. " calls " .. calls
		f:Destroy(); return s
	end)
end
withCallback("C3.callbackTrue", function() return true end)
withCallback("C4.callbackFalse", function() return false end)
withCallback("C5.callbackNil", function() return nil end)
withCallback("C6.callbackError", function() error("no") end)
withCallback("C6.callbackErrorAfterRead", function() error("no") end, true)
withCallback("C7.callbackNumber", function() return 5 end)
try("C8.callbackWhenByName", function()
	local f, l, items = sorted()
	local calls = 0
	local ok, e = pcall(function() l:SetCustomSortFunction(function() calls += 1; return true end) end)
	local s = tostring(ok) .. " " .. tostring(e) .. " calls " .. calls .. " -> " .. order(items)
	l.SortOrder = Enum.SortOrder.Custom
	s = s .. " custom -> " .. order(items) .. " calls " .. calls
	f:Destroy(); return s
end)
try("C9.callbackBadArgument", function()
	local l = Instance.new("UIListLayout")
	local ok, e = pcall(function() l:SetCustomSortFunction(5) end)
	local ok2, e2 = pcall(function() l:SetCustomSortFunction("x") end)
	local ok3, e3 = pcall(function() l:SetCustomSortFunction({}) end)
	return tostring(ok) .. " " .. tostring(e) .. " | " .. tostring(ok2) .. " " .. tostring(e2) .. " | " .. tostring(ok3) .. " " .. tostring(e3)
end)

-- E: deeper rooms for text that sizes itself.
try("E1.twoAutomaticParents", function()
	local f = frame(sg, 300, 200)
	local p1 = frame(f, 0, 0, 50, 20); p1.AutomaticSize = A.XY
	local p2 = frame(p1, 0, 0, 30, 10); p2.AutomaticSize = A.XY
	local t = tl(p2, S(0, 0, 0, 0), "Hello", true, A.XY)
	local s = info(t) .. " p2 " .. rect(p2) .. " p1 " .. rect(p1)
	t.Text = LONG; s = s .. " // long " .. info(t) .. " p2 " .. rect(p2) .. " p1 " .. rect(p1)
	f:Destroy(); return s
end)
try("E2.parentAutomaticAcross", function()
	local f = frame(sg, 300, 200)
	local p = frame(f, 0, 50, 100, 60); p.AutomaticSize = A.X
	local t = tl(p, S(0, 0, 0, 0), "Hello", true, A.XY)
	local s = info(t) .. " p " .. rect(p)
	p.AutomaticSize = A.Y; p.Size = S(0, 80, 0, 0)
	s = s .. " // down " .. info(t) .. " p " .. rect(p)
	f:Destroy(); return s
end)
try("E3.inTheLayer", function()
	local t = tl(sg, S(0, 0, 0, 0), "Hello", true, A.XY)
	local s = info(t)
	t.Position = S(0.5, 0, 0.5, 0); s = s .. " // centre " .. info(t)
	t.Text = LONG; t.Position = S(0, 0, 0, 0); s = s .. " // long " .. info(t)
	t:Destroy(); return s
end)
try("E4.ownScale", function()
	local f = frame(sg, 120, 90)
	local t = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY); local u = Instance.new("UIScale", t); u.Scale = 2
	local s = info(t)
	u.Scale = 0.5; s = s .. " // half " .. info(t)
	f:Destroy(); return s
end)
try("E5.classes", function()
	local f = frame(sg, 120, 90)
	local b = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY, "TextButton")
	local x = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY, "TextBox")
	local s = "button " .. info(b) .. " box " .. info(x)
	f:Destroy(); return s
end)
try("E6.maxTextSize", function()
	local f = frame(sg, 120, 90)
	local t = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY); maxText(20)(t)
	local s = info(t)
	t.Text = LONG; s = s .. " // long " .. info(t)
	f:Destroy(); return s
end)
try("E7.parentConstraint", function()
	local f = frame(sg, 300, 200)
	local p = frame(f, 0, 0, 100, 50); p.AutomaticSize = A.XY
	local c = Instance.new("UISizeConstraint"); c.MaxSize = V(90, 40); c.Parent = p
	local t = tl(p, S(0, 0, 0, 0), "Hello", true, A.XY)
	local s = info(t) .. " p " .. rect(p)
	f:Destroy(); return s
end)
try("E8.listOfTexts", function()
	local f = frame(sg, 120, 90); local l = Instance.new("UIListLayout", f); l.SortOrder = Enum.SortOrder.LayoutOrder
	local a = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY); a.LayoutOrder = 1
	local b = tl(f, S(0, 0, 0, 0), "Hello", true, A.XY); b.LayoutOrder = 2
	local s = "a " .. rect(a) .. " b=" .. tostring(a.TextBounds) .. " / b " .. rect(b) .. " b=" .. tostring(b.TextBounds) .. " content " .. tostring(l.AbsoluteContentSize)
	f:Destroy(); return s
end)
try("E9.automaticListParent", function()
	local f = frame(sg, 300, 200)
	local p = frame(f, 0, 0, 20, 10); p.AutomaticSize = A.XY; local l = Instance.new("UIListLayout", p); l.SortOrder = Enum.SortOrder.LayoutOrder
	local a = frame(p, 40, 30); a.LayoutOrder = 1
	local t = tl(p, S(0, 0, 0, 0), "Hello", true, A.XY); t.LayoutOrder = 2
	local s = info(t) .. " at " .. tostring(t.AbsolutePosition) .. " p " .. rect(p)
	f:Destroy(); return s
end)

-- G: flex rounding with three items.
try("G1.flexThree", function()
	local f = frame(sg, 400, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal; l.SortOrder = Enum.SortOrder.LayoutOrder
	local items = {}
	for i = 1, 3 do
		local x = frame(f, 50, 20); x.LayoutOrder = i; items[i] = x
		local flex = Instance.new("UIFlexItem", x); flex.FlexMode = Enum.UIFlexMode.Custom; flex.GrowRatio = i; flex.ShrinkRatio = i
	end
	local s = "grow " .. rect(items[1]) .. " / " .. rect(items[2]) .. " / " .. rect(items[3])
	for i = 1, 3 do items[i].Size = S(0, 200, 0, 20) end
	s = s .. " // shrink " .. rect(items[1]) .. " / " .. rect(items[2]) .. " / " .. rect(items[3])
	items[1].Size = S(0, 100, 0, 20); items[2].Size = S(0, 250, 0, 20); items[3].Size = S(0, 150, 0, 20)
	s = s .. " // shrink uneven " .. rect(items[1]) .. " / " .. rect(items[2]) .. " / " .. rect(items[3])
	f:Destroy(); return s
end)
try("G2.flexFill", function()
	local f = frame(sg, 400, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal; l.SortOrder = Enum.SortOrder.LayoutOrder
	l.HorizontalFlex = Enum.UIFlexAlignment.Fill; l.Padding = UDim.new(0, 7)
	local items = {}
	for i = 1, 3 do local x = frame(f, 30 * i, 20); x.LayoutOrder = i; items[i] = x end
	local s = "fill " .. rect(items[1]) .. " / " .. rect(items[2]) .. " / " .. rect(items[3])
	f.Size = S(0, 100, 0, 50)
	s = s .. " // narrow " .. rect(items[1]) .. " / " .. rect(items[2]) .. " / " .. rect(items[3])
	f:Destroy(); return s
end)

-- H: TextScaled in boxes too small for the text.
try("H1.narrow", function()
	local parts = {}
	for _, w in ipairs({ 0, 1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 20 }) do
		local f = frame(sg, 300, 200); local t = tl(f, S(0, w, 0, 50), "Hello", true)
		table.insert(parts, w .. ": " .. tostring(t.TextBounds) .. " " .. tostring(t.TextFits))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("H2.short", function()
	local parts = {}
	for _, h in ipairs({ 0, 1, 2, 3, 5, 8 }) do
		local f = frame(sg, 300, 200); local t = tl(f, S(0, 200, 0, h), "Hello", true)
		table.insert(parts, h .. ": " .. tostring(t.TextBounds) .. " " .. tostring(t.TextFits))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("H3.narrowOther", function()
	local parts = {}
	for _, c in ipairs({ { 3, "Hi" }, { 5, "Hi" }, { 5, "A B" }, { 5, "Welcome to my house!" }, { 2, "W" }, { 5, "W" }, { 0, "W" }, { 0, "Hi" } }) do
		local f = frame(sg, 300, 200); local t = tl(f, S(0, c[1], 0, 50), c[2], true)
		table.insert(parts, c[1] .. " " .. c[2] .. ": " .. tostring(t.TextBounds) .. " " .. tostring(t.TextFits))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("H4.plainNarrow", function()
	local parts = {}
	for _, w in ipairs({ 0, 1, 3, 5, 10 }) do
		local f = frame(sg, 300, 200); local t = tl(f, S(0, w, 0, 50), "Hello"); t.TextWrapped = true
		table.insert(parts, w .. ": " .. tostring(t.TextBounds) .. " " .. tostring(t.TextFits))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
sg:Destroy()
emit("DONE")
