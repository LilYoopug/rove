--!strict
-- Realistic: a typed script; Instance-typed locals compile to the UDATA opcodes (H4).
local p: Instance = game
local players: Players = game:GetService("Players")
local lp: Player = players.LocalPlayer :: Player
local char: Model? = lp.Character
local function describe(i: Instance): string
	return i.ClassName .. ":" .. i.Name
end
print(describe(p), describe(lp))
if char then
	local hum: Humanoid? = char:FindFirstChildOfClass("Humanoid")
	if hum then
		hum.WalkSpeed = 20
		print("speed", hum.WalkSpeed)
	end
end
local part: Part = Instance.new("Part")
part.Name = "TypedPart"
part.Anchored = true
part.Parent = workspace
print(part:GetFullName())
