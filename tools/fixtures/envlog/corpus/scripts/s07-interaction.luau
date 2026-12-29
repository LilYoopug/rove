-- Surface (interaction): fireclickdetector, fireproximityprompt, firetouchinterest (spammed: touch rate).
-- corpus fixture: interactables a game would have
local pad = Instance.new("Part"); pad.Name = "CoinPad"; pad.Anchored = true; pad.Parent = workspace
local cd = Instance.new("ClickDetector", pad)
local pp = Instance.new("ProximityPrompt", pad)
cd.MouseClick:Connect(function() print("game: clicked") end)
pad.Touched:Connect(function() end)
-- end fixture
local hrp = game:GetService("Players").LocalPlayer.Character:FindFirstChild("HumanoidRootPart")
fireclickdetector(cd)
fireclickdetector(cd, 0)
pcall(fireproximityprompt, pp)
for _ = 1, 60 do
	firetouchinterest(hrp, pad, 0)
	firetouchinterest(hrp, pad, 1)
end
print("touched")
