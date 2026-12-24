-- Real-client probe: SetCustomSortFunction orders with other LayoutOrders and item counts, where flexed items
-- start, and text measured at very small sizes. Objects are kept in locals. No :Connect, no HttpGet, no yields.
local NAME = "gui12.txt"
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
local function frame(parent, w, h, x, y, name)
	local f = Instance.new("Frame"); f.Size = S(0, w or 100, 0, h or 50); f.Position = S(0, x or 0, 0, y or 0)
	if name then f.Name = name end
	f.Parent = parent
	return f
end
local function rect(g) return tostring(g.AbsolutePosition) .. " " .. tostring(g.AbsoluteSize) end
emit("screen=" .. tostring(workspace.CurrentCamera.ViewportSize))
local function order(items)
	local list = table.clone(items)
	table.sort(list, function(p, q) local a, b = p.AbsolutePosition, q.AbsolutePosition; if a.Y ~= b.Y then return a.Y < b.Y end return a.X < b.X end)
	local names = {}
	for i, x in ipairs(list) do names[i] = x.Name end
	return table.concat(names, "")
end
local function ys(items)
	local t = {}
	for i, x in ipairs(items) do t[i] = x.Name .. "@" .. tostring(x.AbsolutePosition.Y) end
	return table.concat(t, ",")
end
-- names: the order items are made in; orders: LayoutOrder by name
local function sorted(names, orders, sortOrder)
	local f = frame(sg, 200, 400); local l = Instance.new("UIListLayout")
	if sortOrder then l.SortOrder = sortOrder end
	l.Parent = f
	local items = {}
	for i, n in ipairs(names) do local x = frame(f, 10, 10 * i, 0, 0, n); if orders then x.LayoutOrder = orders[n] end; items[i] = x end
	return f, l, items
end
local BAC = { "b", "a", "c" }
local GUI8 = { b = 3, a = 2, c = 1 }
local GUI11 = { b = 3, a = 1, c = 2 }
try("C1.unreadGui8Orders", function()
	local f, l, items = sorted(BAC, GUI8); l.SortOrder = Enum.SortOrder.Custom
	local s = order(items) .. " " .. ys(items); f:Destroy(); return s
end)
try("C1.unreadNoOrders", function()
	local f, l, items = sorted(BAC, nil); l.SortOrder = Enum.SortOrder.Custom
	local s = order(items) .. " " .. ys(items); f:Destroy(); return s
end)
try("C1.unreadSameOrders", function()
	local f, l, items = sorted(BAC, { b = 5, a = 5, c = 5 }); l.SortOrder = Enum.SortOrder.Custom
	local s = order(items) .. " " .. ys(items); f:Destroy(); return s
end)
local function withCallback(name, names, orders, answers, read, fromOrder)
	try(name, function()
		local f, l, items = sorted(names, orders, fromOrder)
		local s = ""
		if read then s = order(items) .. " " end
		l.SortOrder = Enum.SortOrder.Custom
		local calls = 0
		local ok, e = pcall(function()
			l:SetCustomSortFunction(function(a, b)
				calls += 1
				local answer = answers
				if type(answers) == "table" then answer = answers[(calls - 1) % #answers + 1] end
				if answer == "error" then error("no") end
				if answer == "index" then return a.Name > b.Name end
				return answer
			end)
		end)
		s = s .. tostring(ok) .. " " .. tostring(e) .. " calls " .. calls .. " -> " .. order(items) .. " " .. ys(items)
		local ok2, e2 = pcall(function() l:ApplyLayout() end)
		s = s .. " apply=" .. tostring(ok2) .. " calls " .. calls .. " -> " .. order(items)
		f:Destroy(); return s
	end)
end
withCallback("C2.errorGui8Orders", BAC, GUI8, "error")
withCallback("C2.indexGui8Orders", BAC, GUI8, "index")
withCallback("C2.errorGui11Orders", BAC, GUI11, "error")
withCallback("C2.indexGui11Orders", BAC, GUI11, "index")
withCallback("C2.errorNoOrders", BAC, nil, "error")
withCallback("C2.errorFromLayoutOrder", BAC, GUI8, "error", false, Enum.SortOrder.LayoutOrder)
withCallback("C2.errorFromLayoutOrder11", BAC, GUI11, "error", false, Enum.SortOrder.LayoutOrder)
withCallback("C3.trueGui8Orders", BAC, GUI8, true)
withCallback("C3.falseGui8Orders", BAC, GUI8, false)
withCallback("C3.trueNoOrders", BAC, nil, true)
withCallback("C3.falseNoOrders", BAC, nil, false)
local FIVE = { "d", "b", "e", "a", "c" }
withCallback("C4.four.true", { "d", "b", "a", "c" }, nil, true)
withCallback("C4.four.false", { "d", "b", "a", "c" }, nil, false)
withCallback("C4.five.true", FIVE, nil, true)
withCallback("C4.five.false", FIVE, nil, false)
withCallback("C4.five.trueFalse", FIVE, nil, { true, false })
withCallback("C4.five.falseTrue", FIVE, nil, { false, true })
withCallback("C4.five.ttf", FIVE, nil, { true, true, false })
withCallback("C4.five.fft", FIVE, nil, { false, false, true })
withCallback("C4.two.true", { "b", "a" }, nil, true)
withCallback("C4.two.false", { "b", "a" }, nil, false)
withCallback("C4.one.true", { "a" }, nil, true)
withCallback("C5.five.trueAfterRead", FIVE, nil, true, true)
withCallback("C5.five.fromLayoutOrder", FIVE, { d = 2, b = 5, e = 1, a = 4, c = 3 }, true, false, Enum.SortOrder.LayoutOrder)
withCallback("C5.five.fromLayoutOrderFalse", FIVE, { d = 2, b = 5, e = 1, a = 4, c = 3 }, false, false, Enum.SortOrder.LayoutOrder)

-- G: where flexed items start.
local function flex(name, width, pad, sizes, grow, shrink, fill)
	try(name, function()
		local f = frame(sg, width, 50); local l = Instance.new("UIListLayout", f); l.FillDirection = Enum.FillDirection.Horizontal; l.SortOrder = Enum.SortOrder.LayoutOrder
		l.Padding = UDim.new(0, pad)
		if fill then l.HorizontalFlex = Enum.UIFlexAlignment.Fill end
		local items = {}
		for i, w in ipairs(sizes) do
			local x = frame(f, w, 20); x.LayoutOrder = i; items[i] = x
			if grow then local flexItem = Instance.new("UIFlexItem", x); flexItem.FlexMode = Enum.UIFlexMode.Custom; flexItem.GrowRatio = grow[i]; flexItem.ShrinkRatio = shrink[i] end
		end
		local parts = {}
		for i, x in ipairs(items) do parts[i] = tostring(x.AbsolutePosition.X) .. "+" .. tostring(x.AbsoluteSize.X) end
		f:Destroy(); return table.concat(parts, " | ")
	end)
end
flex("G1.shrinkTwo", 400, 0, { 100, 350 }, { 1, 1 }, { 1, 2 })
flex("G2.shrinkThree", 400, 0, { 100, 250, 150 }, { 1, 1, 1 }, { 1, 2, 3 })
flex("G3.shrinkThreeEven", 400, 0, { 100, 250, 150 }, { 1, 1, 1 }, { 1, 1, 1 })
flex("G4.shrinkFour", 400, 0, { 100, 250, 150, 70 }, { 1, 1, 1, 1 }, { 1, 1, 1, 1 })
flex("G5.fillThree", 400, 7, { 30, 60, 90 }, nil, nil, true)
flex("G6.fillThreeNoPad", 400, 0, { 30, 60, 90 }, nil, nil, true)
flex("G7.fillFour", 400, 0, { 30, 60, 90, 20 }, nil, nil, true)
flex("G8.growThree", 400, 0, { 30, 60, 90 }, { 1, 1, 1 }, { 1, 1, 1 })
flex("G9.growSeven", 1000, 0, { 10, 20, 30, 40, 50, 60, 70 }, { 1, 2, 3, 4, 5, 6, 7 }, { 1, 1, 1, 1, 1, 1, 1 })
flex("G10.fillNarrowThree", 100, 0, { 30, 60, 90 }, nil, nil, true)
flex("G11.fillNarrowFour", 100, 3, { 30, 60, 90, 20 }, nil, nil, true)

-- H: text at very small sizes, not scaled and scaled.
try("H1.smallSizes", function()
	local parts = {}
	for _, size in ipairs({ 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12 }) do
		local f = frame(sg, 300, 200)
		local t = Instance.new("TextLabel"); t.Size = S(0, 200, 0, 50); t.Font = Enum.Font.SourceSans; t.Text = "Hello"; t.TextSize = size; t.Parent = f
		local w = Instance.new("TextLabel"); w.Size = S(0, 200, 0, 50); w.Font = Enum.Font.SourceSans; w.Text = "W"; w.TextSize = size; w.Parent = f
		table.insert(parts, size .. " reads " .. tostring(t.TextSize) .. ": " .. tostring(t.TextBounds) .. " W " .. tostring(w.TextBounds))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("H2.scaledHeights", function()
	local parts = {}
	for _, h in ipairs({ 1, 2, 3, 4, 5, 6, 7 }) do
		local f = frame(sg, 300, 200)
		local t = Instance.new("TextLabel"); t.Size = S(0, 200, 0, h); t.Font = Enum.Font.SourceSans; t.Text = "W"; t.TextScaled = true; t.Parent = f
		table.insert(parts, h .. ": " .. tostring(t.TextBounds))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
try("H3.scaledWidths", function()
	local parts = {}
	for _, w in ipairs({ 1, 2, 3, 4, 5, 6, 7, 8, 9 }) do
		local f = frame(sg, 300, 200)
		local t = Instance.new("TextLabel"); t.Size = S(0, w, 0, 50); t.Font = Enum.Font.SourceSans; t.Text = "W"; t.TextScaled = true; t.Parent = f
		table.insert(parts, w .. ": " .. tostring(t.TextBounds))
		f:Destroy()
	end
	return table.concat(parts, " | ")
end)
sg:Destroy()
emit("DONE")
