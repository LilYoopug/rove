-- Every datatype, Instance and binding metatable put on values that are not of
-- its type (tables, newproxies, other datatypes' userdata, and through the
-- global type metatables nil, numbers, strings, booleans, vectors, functions,
-- threads and buffers), then used every way a script can. Each use must
-- return or raise an error: a crash ends the run before the last line. Each
-- of the metatable's functions called with a table, a newproxy or another
-- type's value as its first argument must raise one (`accepted` lists any
-- that returned instead).
local LIGHT = rawget(getfenv(), "LIGHT") -- a light userdata, when the host gives one
local samples, order = {}, {}
local function sample(name, make)
	local ok, value = pcall(make)
	if ok and value ~= nil and getrawmetatable(value) then
		samples[name] = value
		table.insert(order, name)
	end
end
sample("CFrame", function() return CFrame.new(1, 2, 3) end)
sample("Vector3", function() return Vector3.new(1, 2, 3) end)
sample("Vector2", function() return Vector2.new(1, 2) end)
sample("Vector3int16", function() return Vector3int16.new(1, 2, 3) end)
sample("Vector2int16", function() return Vector2int16.new(1, 2) end)
sample("Color3", function() return Color3.new(1, 0, 0) end)
sample("BrickColor", function() return BrickColor.new("Bright red") end)
sample("UDim", function() return UDim.new(1, 2) end)
sample("UDim2", function() return UDim2.new(1, 2, 3, 4) end)
sample("Rect", function() return Rect.new(1, 2, 3, 4) end)
sample("NumberRange", function() return NumberRange.new(1, 2) end)
sample("NumberSequence", function() return NumberSequence.new(1) end)
sample("NumberSequenceKeypoint", function() return NumberSequenceKeypoint.new(0, 1) end)
sample("ColorSequence", function() return ColorSequence.new(Color3.new()) end)
sample("ColorSequenceKeypoint", function() return ColorSequenceKeypoint.new(0, Color3.new()) end)
sample("TweenInfo", function() return TweenInfo.new(1) end)
sample("Ray", function() return Ray.new(Vector3.new(), Vector3.new(1, 0, 0)) end)
sample("Region3", function() return Region3.new(Vector3.new(), Vector3.new(1, 1, 1)) end)
sample("Region3int16", function() return Region3int16.new(Vector3int16.new(), Vector3int16.new(1, 1, 1)) end)
sample("Axes", function() return Axes.new(Enum.Axis.X) end)
sample("Faces", function() return Faces.new(Enum.NormalId.Top) end)
sample("PhysicalProperties", function() return PhysicalProperties.new(1, 1, 1) end)
sample("Random", function() return Random.new(1) end)
sample("DateTime", function() return DateTime.now() end)
sample("Font", function() return Font.new("rbxasset://fonts/families/Arial.json") end)
sample("RaycastParams", function() return RaycastParams.new() end)
sample("OverlapParams", function() return OverlapParams.new() end)
sample("RaycastResult", function()
	local p = Instance.new("Part")
	p.Anchored = true
	p.Size = Vector3.new(10, 1, 10)
	p.Position = Vector3.new(0, -50, 0)
	p.Parent = workspace
	return workspace:Raycast(Vector3.new(0, -40, 0), Vector3.new(0, -20, 0))
end)
sample("PathWaypoint", function() return PathWaypoint.new(Vector3.new(), Enum.PathWaypointAction.Walk) end)
sample("CatalogSearchParams", function() return CatalogSearchParams.new() end)
sample("FloatCurveKey", function() return FloatCurveKey.new(0, 1, Enum.KeyInterpolationMode.Linear) end)
sample("RotationCurveKey", function() return RotationCurveKey.new(0, CFrame.new(), Enum.KeyInterpolationMode.Linear) end)
sample("Path2DControlPoint", function() return Path2DControlPoint.new() end)
sample("Content", function() return Content.fromUri("rbxassetid://1") end)
sample("SharedTable", function() return SharedTable.new({ a = 1 }) end)
sample("DockWidgetPluginGuiInfo", function() return DockWidgetPluginGuiInfo.new() end)
sample("Instance", function() return Instance.new("Part") end)
sample("RBXScriptSignal", function() return workspace.ChildAdded end)
sample("RBXScriptConnection", function() return workspace.ChildAdded:Connect(function() end) end)
sample("EnumItem", function() return Enum.Material.Plastic end)
sample("Enum", function() return Enum.Material end)
sample("Enums", function() return Enum end)
sample("Drawing", function() return Drawing.new("Line") end)
sample("TweenBase", function() return game:GetService("TweenService"):Create(Instance.new("Part"), TweenInfo.new(1), {}) end)
-- Whatever else the heap holds: the binding's own userdata (its error values,
-- callback state) and types not named above.
for _, v in getgc() do
	if type(v) == "userdata" then
		local mt = getrawmetatable(v)
		local known = false
		for _, name in order do
			if getrawmetatable(samples[name]) == mt then
				known = true
				break
			end
		end
		if mt and not known then
			local name = "gc:" .. tostring(rawget(mt, "__type"))
			while samples[name] do name ..= "'" end
			samples[name] = v
			table.insert(order, name)
		end
	end
end

local KEYS = { "X", "Y", "Z", "Position", "Name", "Parent", "ClassName", "R", "Magnitude", "Unit", "Value",
	"Lerp", "Connect", "GetService", "IsA", "Min", "Max", "Width", "Keypoints", "Time", "Scale", "Offset",
	"Origin", "UnixTimestamp", "Size", "EnumType", "Family", "Material", "Connected", "Nope", 1, 2.5, true }
local METHODS = { "Destroy", "Remove", "Lerp", "X", "GetService", "IsA", "Connect", "ToWorldSpace", "Dot",
	"GetChildren", "FindFirstChild", "NextNumber", "ToHex", "Disconnect", "GetEnumItems", "FuzzyEq", "Inverse",
	"GetComponents", "GetFullName", "GetAttribute", "ToUniversalTime", "Clone", "Nope" }

local function ops(w, s)
	local list = {}
	for _, k in KEYS do
		table.insert(list, function() return w[k] end)
		table.insert(list, function() w[k] = 1 end)
		table.insert(list, function() w[k] = s end)
	end
	for _, m in METHODS do
		table.insert(list, function() return w[m](w, s) end)
		table.insert(list, function() return w[m](s, w) end)
	end
	for _, f in {
		function() return w:Lerp(s, 0.5) end, function() return w:X() end,
		function() return w:GetService("Players") end, function() return w:IsA("Part") end,
		function() return w:Connect(print) end, function() return w:Nope() end,
		function() return w:ToWorldSpace(s) end, function() return w:Dot(s) end,
		function() return w:GetChildren() end, function() return w:FindFirstChild("x") end,
		function() return w:NextNumber() end, function() return w:ToHex() end,
		function() return w:Disconnect() end, function() return w:GetEnumItems() end,
		function() return w:FuzzyEq(s) end, function() return w:Inverse() end,
		function() return w:GetComponents() end, function() return w:GetFullName() end,
		function() return w:GetAttribute("a") end, function() return w:SetAttribute("a", 1) end,
		function() return w:GetPropertyChangedSignal("Name") end, function() return w:Clone() end,
		function() return w + s end, function() return s + w end, function() return w - s end,
		function() return s - w end, function() return w * s end, function() return s * w end,
		function() return w / s end, function() return s / w end, function() return w // s end,
		function() return w % s end, function() return w ^ s end, function() return -w end,
		function() return w + w end, function() return w * w end, function() return w * 2 end,
		function() return 2 * w end, function() return w * Vector3.new(1, 2, 3) end,
		function() return w == s end, function() return s == w end, function() return w == w end,
		function() return w < s end, function() return s < w end, function() return w <= s end,
		function() return s <= w end, function() return w < w end, function() return w <= w end,
		function() return tostring(w) end, function() return #w end, function() return w .. "a" end,
		function() return "a" .. w end, function() return w() end, function() return w(s, 1) end,
		function() for _ in w do break end end, function() return typeof(w) end,
		function() return Instance.new(w) end, function() return Instance.new("Part", w) end,
		function() local p = Instance.new("Part") p.Parent = w end, function() return CFrame.new(w) end,
		function() return Vector3.new(1, 2, 3) + w end, function() return Color3.new(w) end,
		function() return UDim2.new(w) end, function() return Vector2.new(w) end,
		function() return workspace:IsAncestorOf(w) end, function() return game.IsA(w, "Part") end,
		function() return cloneref(w) end, function() return compareinstances(w, game) end,
		function() return compareinstances(game, w) end, function() return getrawmetatable(w) end,
		function() return typeof(w) end, function() return rawequal(w, s) end,
		function() return error(w) end,
		function() return string.format("%s", w) end, function() return tostring(w) .. "" end,
	} do
		table.insert(list, f)
	end
	return list
end

local stats = { calls = 0, errors = 0 }
local accepted = {}
local since_yield = 0
local function try(f, ...)
	stats.calls += 1
	if not pcall(f, ...) then
		stats.errors += 1
	end
end
-- Lets the scheduler run between batches, as a script that runs this long must.
local function breathe()
	if stats.calls - since_yield >= 5000 and coroutine.isyieldable() then
		since_yield = stats.calls
		task.wait()
	end
end

-- Calls every function of `mt` directly with `w` as self or operand. With
-- `name`, a call with `w` first that returns is noted in `accepted` (numbers
-- and the other primitives are fair operands of some, so they pass none).
local function direct(mt, w, s, name)
	for key, fn in mt do
		if type(fn) == "function" then
			local function first(...)
				stats.calls += 1
				if pcall(fn, w, ...) then
					if name and #accepted < 50 then
						table.insert(accepted, name .. "." .. tostring(key) .. "(" .. typeof(w) .. ", " .. select("#", ...) .. " more)")
					end
				else
					stats.errors += 1
				end
			end
			first()
			first("X")
			first("Name")
			first("Lerp")
			first(1)
			first(s)
			try(fn, s, w)
			first(w)
			first("X", 1)
			first("Name", s)
			if key == "__namecall" then
				for _, m in METHODS do
					setnamecallmethod(m)
					first()
					setnamecallmethod(m)
					first(s)
				end
				setnamecallmethod("Nope")
			end
		end
	end
end

-- Uses `w` every way while it has `mt`.
local function swapped(mt, w, s)
	local old = getrawmetatable(w)
	setrawmetatable(w, mt)
	for _, f in ops(w, s) do
		try(f)
	end
	setrawmetatable(w, old)
end

local function noop() end
local primitives = { nil, 0, "s", true, Vector3.new(1, 2, 3), noop, coroutine.create(noop), buffer.create(4) }
local nprimitives = 8
if LIGHT ~= nil then
	nprimitives += 1
	primitives[nprimitives] = LIGHT
end

for _, name in order do
	local s = samples[name]
	local mt = getrawmetatable(s)
	local before = stats.calls
	-- A table, newproxies and every other type's value (Rove's Tweens are
	-- Instances with a metatable of their own: no wrong value for Instance's).
	local wrongs = { {}, newproxy(false), newproxy(true) }
	for _, other in order do
		local o = samples[other]
		if getrawmetatable(o) ~= mt and type(o) == "userdata" and typeof(o) ~= rawget(mt, "__type") then
			table.insert(wrongs, o)
		end
	end
	for _, w in wrongs do
		direct(mt, w, s, name)
		swapped(mt, w, s)
		breathe()
	end
	for i = 1, nprimitives do
		local w = primitives[i]
		direct(mt, w, s)
		if type(w) ~= "userdata" or i == nprimitives and LIGHT ~= nil then
			swapped(mt, w, s)
		end
		breathe()
	end
	print(string.format("%-26s %6d uses", name, stats.calls - before))
end
-- The genuine values still work.
assert(CFrame.new(1, 2, 3).X == 1 and Color3.new(1, 0, 0).R == 1 and Vector2.new(1, 2).Y == 2)
assert(workspace.Name == "Workspace" and ("x"):upper() == "X" and Vector3.new(1, 2, 3).Z == 3)
local summary = string.format("DONE %d metatables, %d uses, %d raised errors, %d wrong selves accepted", #order,
	stats.calls, stats.errors, #accepted)
print(summary)
return summary, table.concat(order, ","), table.concat(accepted, "\n")
