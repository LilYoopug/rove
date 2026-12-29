-- Surface (game API): GetService, index chains, FindFirstChild / WaitForChild paths, property writes, Instance.new, Clone, Destroy.
local Lighting = game:GetService("Lighting")
Lighting.ClockTime = 14
Lighting.Brightness = 3
Lighting.FogEnd = 1e5
local ws = game:GetService("Workspace")
local p = ws:FindFirstChild("Passive_00005")
print(p and p:GetFullName(), p and p.Size, p and p.CFrame)
local clone = p and p:Clone()
if clone then clone.Name = "CorpusClone"; clone.Parent = ws; clone.Color = Color3.new(0, 1, 0) end
local waited = ws:WaitForChild("Passive_00006", 2)
local missing = ws:WaitForChild("DoesNotExist", 0.2)
print(waited, missing)
for _, d in ipairs(ws:GetChildren()) do if d.Name == "CorpusClone" then d:Destroy() end end
local cam = ws.CurrentCamera
print(cam and cam.FieldOfView, #ws:GetDescendants())
local s = Instance.new("Sound"); s.SoundId = "rbxassetid://1"; s.Parent = ws
