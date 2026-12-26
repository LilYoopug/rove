-- Values given another type's metatable (a table, a newproxy, another
-- datatype's userdata) passed to the host functions and properties that read
-- their arguments as Roblox values: property setters, attributes, tween goals,
-- spatial queries and their params, bindables and remotes, constructors and
-- methods of other types, and the executor's Instance functions. Each call
-- must return or raise: a crash ends the run before the last line. Then every
-- typed property must refuse each of them, as Roblox does: a value is what it
-- was made as, and a Color3 wearing UDim2's metatable is no UDim2 (`accepted`
-- lists the ones a property took instead).
local samples = {
	CFrame = CFrame.new(1, 2, 3), Vector3 = Vector3.new(1, 2, 3), Vector2 = Vector2.new(1, 2),
	Color3 = Color3.new(1, 0, 0), UDim2 = UDim2.new(1, 2, 3, 4), UDim = UDim.new(1, 2),
	BrickColor = BrickColor.new("Bright red"), Instance = Instance.new("Part"), EnumItem = Enum.Material.Plastic,
	Enum = Enum.Material, RBXScriptSignal = workspace.ChildAdded, NumberSequence = NumberSequence.new(1),
	ColorSequence = ColorSequence.new(Color3.new()), NumberRange = NumberRange.new(1, 2),
	Rect = Rect.new(1, 2, 3, 4), Font = Font.new("rbxasset://fonts/families/Arial.json"),
	TweenInfo = TweenInfo.new(1), RaycastParams = RaycastParams.new(), OverlapParams = OverlapParams.new(),
	PhysicalProperties = PhysicalProperties.new(1, 1, 1), Faces = Faces.new(Enum.NormalId.Top),
	Axes = Axes.new(Enum.Axis.X), Ray = Ray.new(Vector3.new(), Vector3.new(1, 0, 0)),
	Region3 = Region3.new(Vector3.new(), Vector3.new(1, 1, 1)), Vector3int16 = Vector3int16.new(1, 2, 3),
	Vector2int16 = Vector2int16.new(1, 2), DateTime = DateTime.now(), Random = Random.new(1),
	Content = Content.fromUri("rbxassetid://1"), SharedTable = SharedTable.new({ a = 1 }),
	NumberSequenceKeypoint = NumberSequenceKeypoint.new(0, 1),
	ColorSequenceKeypoint = ColorSequenceKeypoint.new(0, Color3.new()),
	RBXScriptConnection = workspace.ChildAdded:Connect(function() end),
}
local order = {}
for name in samples do
	table.insert(order, name)
end
table.sort(order)

local function service(name)
	local ok, found = pcall(game.GetService, game, name)
	return ok and found or nil
end
local HttpService, TweenService = service("HttpService"), service("TweenService")
local CollectionService, Debris = service("CollectionService"), service("Debris")
-- The executor's functions, where the host gives them.
local env = getfenv()
local function exec(name, ...)
	local f = rawget(env, name) or env[name]
	if type(f) == "function" then
		return f(...)
	end
	return nil
end

local folder = Instance.new("Folder")
folder.Parent = workspace
local part = Instance.new("Part")
part.Anchored = true
part.Parent = folder
local gui = Instance.new("ScreenGui")
gui.Parent = folder
local frame = Instance.new("Frame")
frame.Parent = gui
local label = Instance.new("TextLabel")
label.Parent = gui
local emitter = Instance.new("ParticleEmitter")
emitter.Parent = part
local bindable = Instance.new("BindableEvent")
bindable.Parent = folder
local received = 0
bindable.Event:Connect(function(...)
	received += select("#", ...)
end)
local invoked = Instance.new("BindableFunction")
invoked.Parent = folder
invoked.OnInvoke = function(...)
	return ...
end
local remote = Instance.new("RemoteEvent")
remote.Parent = folder
local values = {}
for _, class in { "ObjectValue", "CFrameValue", "Color3Value", "Vector3Value", "BrickColorValue", "RayValue" } do
	local value = Instance.new(class)
	value.Parent = folder
	values[class] = value
end
local model = Instance.new("Model")
model.Parent = folder
local weld = Instance.new("Weld")
weld.Parent = part
local attachment = Instance.new("Attachment")
attachment.Parent = part

-- Every typed property a script can write, written with one value.
local assignments = {
	{ "Part.CFrame", function(f) part.CFrame = f end }, { "Part.Size", function(f) part.Size = f end },
	{ "Part.Position", function(f) part.Position = f end }, { "Part.Color", function(f) part.Color = f end },
	{ "Part.BrickColor", function(f) part.BrickColor = f end },
	{ "Part.Material", function(f) part.Material = f end },
	{ "Part.CustomPhysicalProperties", function(f) part.CustomPhysicalProperties = f end },
	{ "Part.AssemblyLinearVelocity", function(f) part.AssemblyLinearVelocity = f end },
	{ "Part.Parent", function(f) part.Parent = f end },
	{ "Frame.Position", function(f) frame.Position = f end }, { "Frame.Size", function(f) frame.Size = f end },
	{ "Frame.BackgroundColor3", function(f) frame.BackgroundColor3 = f end },
	{ "TextLabel.FontFace", function(f) label.FontFace = f end },
	{ "TextLabel.Font", function(f) label.Font = f end },
	{ "ParticleEmitter.Color", function(f) emitter.Color = f end },
	{ "ParticleEmitter.Transparency", function(f) emitter.Transparency = f end },
	{ "ParticleEmitter.Lifetime", function(f) emitter.Lifetime = f end },
	{ "ObjectValue.Value", function(f) values.ObjectValue.Value = f end },
	{ "CFrameValue.Value", function(f) values.CFrameValue.Value = f end },
	{ "Color3Value.Value", function(f) values.Color3Value.Value = f end },
	{ "Vector3Value.Value", function(f) values.Vector3Value.Value = f end },
	{ "BrickColorValue.Value", function(f) values.BrickColorValue.Value = f end },
	{ "RayValue.Value", function(f) values.RayValue.Value = f end },
	{ "Model.PrimaryPart", function(f) model.PrimaryPart = f end }, { "Weld.Part0", function(f) weld.Part0 = f end },
	{ "Weld.C0", function(f) weld.C0 = f end }, { "Attachment.CFrame", function(f) attachment.CFrame = f end },
}

local uses = {
	function(f) part:SetAttribute("a", f) end, function(f) return part:GetAttribute("a") end,
	function(f) bindable:Fire(f, { f }, { key = f }) end, function(f) return invoked:Invoke(f) end,
	function(f) remote:FireServer(f, { f }) end,
	function(f) return HttpService:JSONEncode({ f }) end, function(f) return HttpService:JSONEncode(f) end,
	function(f) return HttpService:JSONDecode(f) end, function(f) return HttpService:GenerateGUID(f) end,
	function(f) return TweenService:Create(part, f, {}) end,
	function(f) return TweenService:Create(f, TweenInfo.new(1), {}) end,
	function(f) return TweenService:Create(part, TweenInfo.new(1), { CFrame = f, Color = f }) end,
	function(f) return TweenService:Create(frame, TweenInfo.new(1), { Position = f, BackgroundColor3 = f }) end,
	function(f) return workspace:Raycast(Vector3.new(), Vector3.new(0, -1, 0), f) end,
	function(f) return workspace:GetPartBoundsInBox(f, Vector3.new(1, 1, 1)) end,
	function(f) return workspace:GetPartBoundsInBox(CFrame.new(), Vector3.new(1, 1, 1), f) end,
	function(f) return workspace:GetPartsInPart(f) end, function(f) return workspace:FindPartOnRay(f) end,
	function(f) return workspace:FindPartsInRegion3(f) end,
	function(f) return workspace:BulkMoveTo({ part }, { f }) end,
	function(f)
		local params = RaycastParams.new()
		params.FilterDescendantsInstances = { f }
		return params
	end,
	function(f)
		local params = OverlapParams.new()
		params:AddToFilter(f)
		return params
	end,
	function(f) return Instance.new("Part", f) end, function(f) f.Parent = workspace end,
	function(f) return part:IsDescendantOf(f) end, function(f) return folder:IsAncestorOf(f) end,
	function(f) return folder:FindFirstChild(f) end, function(f) return game:GetService(f) end,
	function(f) Debris:AddItem(f, 60) end, function(f) CollectionService:AddTag(f, "tag") end,
	function(f) return CollectionService:HasTag(f, "tag") end,
	function(f) return game:GetService("Players"):GetPlayerFromCharacter(f) end,
	function(f) return part:PivotTo(f) end, function(f) return part:GetPivot() == f end,
	function(f) return frame:TweenPosition(f) end, function(f) return frame:TweenSize(f) end,
	function(f) attachment.WorldCFrame = f end, function(f) part:ApplyImpulse(f) end,
	function(f) return CFrame.new() * f end, function(f) return f * CFrame.new() end,
	function(f) return CFrame.new():ToWorldSpace(f) end, function(f) return CFrame.new():Lerp(f, 0.5) end,
	function(f) return CFrame.new() == f end, function(f) return f == Color3.new() end,
	function(f) return Color3.new():Lerp(f, 0.5) end, function(f) return UDim2.new():Lerp(f, 0.5) end,
	function(f) return Vector2.new():Lerp(f, 0.5) end, function(f) return Vector2.new():Dot(f) end,
	function(f) return Vector3.new():Lerp(f, 0.5) end, function(f) return Vector3.new(1, 2, 3) + f end,
	function(f) return CFrame.new(f) end, function(f) return CFrame.new(f, f) end,
	function(f) return CFrame.lookAt(f, f) end, function(f) return CFrame.fromMatrix(f, f, f) end,
	function(f) return CFrame.fromAxisAngle(f, 1) end, function(f) return Color3.fromRGB(f) end,
	function(f) return Color3.toHSV(f) end, function(f) return UDim2.new(f, f) end,
	function(f) return UDim2.fromScale(f, f) end, function(f) return Rect.new(f, f) end,
	function(f) return NumberSequence.new({ f }) end, function(f) return ColorSequence.new({ f }) end,
	function(f) return ColorSequence.new(f, f) end, function(f) return Ray.new(f, f) end,
	function(f) return Region3.new(f, f) end, function(f) return Region3int16.new(f, f) end,
	function(f) return Vector3int16.new(f) end, function(f) return Font.new(f) end,
	function(f) return TweenInfo.new(f) end, function(f) return BrickColor.new(f) end,
	function(f) return PhysicalProperties.new(f) end, function(f) return Faces.new(f) end,
	function(f) return Axes.new(f) end, function(f) return Random.new(f) end,
	function(f) return DateTime.fromUnixTimestamp(f) end, function(f) return SharedTable.clone(f) end,
	function(f) return SharedTable.size(f) end, function(f) return SharedTable.isFrozen(f) end,
	function(f) return Enum.Material:GetEnumItems()[1] == f end, function(f) return game == f end,
	function(f) return tostring(f) end, function(f) return string.format("%s", f) end,
	function(f) error(f) end, function(f) return table.concat({ f }) end,
	function(f) return setmetatable({}, { __index = f }).X end,
	function(f) return exec("cloneref", f) end, function(f) return exec("compareinstances", f, f) end,
	function(f) return exec("fireclickdetector", f) end, function(f) return exec("firetouchinterest", f, part, 0) end,
	function(f) return exec("firetouchinterest", part, f, 0) end, function(f) return exec("fireproximityprompt", f) end,
	function(f) return exec("getconnections", f) end, function(f) return exec("firesignal", f) end,
	function(f) return exec("gethiddenproperty", f, "Name") end,
	function(f) return exec("sethiddenproperty", f, "Name", "x") end,
	function(f) return exec("isscriptable", f, "Name") end, function(f) return exec("getproperties", f) end,
	function(f) return exec("getcallbackvalue", f, "OnInvoke") end, function(f) return exec("isnetworkowner", f) end,
}

-- A table, a newproxy and two other types' values (one of them a Color3 or a
-- CFrame, whose native front ends read their operands) given `name`'s metatable.
local function fakes_for(name)
	local metatable = getrawmetatable(samples[name])
	return {
		setrawmetatable({}, metatable),
		setrawmetatable(newproxy(false), metatable),
		setrawmetatable(if name == "Color3" then CFrame.new(9, 9, 9) else Color3.new(0.5, 0.5, 0.5), metatable),
		setrawmetatable(if name == "NumberRange" then Rect.new(5, 6, 7, 8) else NumberRange.new(5, 6), metatable),
	}
end

local calls, errors, accepted = 0, 0, {}
for _, name in order do
	for kind, fake in fakes_for(name) do
		for _, use in uses do
			calls += 1
			if not pcall(use, fake) then
				errors += 1
			end
		end
		for _, assignment in assignments do
			calls += 1
			if pcall(assignment[2], fake) then
				if #accepted < 50 then
					table.insert(accepted, assignment[1] .. " took " .. name .. "'s metatable on fake " .. kind)
				end
			else
				errors += 1
			end
		end
	end
	if coroutine.isyieldable() then
		task.wait()
	end
end

-- The genuine values still work.
assert(CFrame.new(1, 2, 3).X == 1 and Color3.new(1, 0, 0).R == 1 and Vector2.new(1, 2).Y == 2)
assert(part.Parent == folder and folder.Parent == workspace and workspace.Name == "Workspace")
frame.Position = UDim2.new(0, 1, 0, 2)
values.ObjectValue.Value = part
assert(frame.Position.X.Offset == 1 and values.ObjectValue.Value == part)
local summary = string.format("DONE %d metatables, %d uses, %d raised errors, %d wrong values taken", #order,
	calls, errors, #accepted)
print(summary)
return summary, table.concat(accepted, "\n")
