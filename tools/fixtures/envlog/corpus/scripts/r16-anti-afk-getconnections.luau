-- Realistic: anti-AFK. Disables the game's Idled connections and nudges VirtualUser.
local Players = game:GetService("Players")
local lp = Players.LocalPlayer
-- corpus fixture: a game handler on Idled so there is something to disable
lp.Idled:Connect(function() print("game: you are idle") end)
-- end fixture
for _, c in ipairs(getconnections(lp.Idled)) do
	if c.Disable then c:Disable() elseif c.Disconnect then c:Disconnect() end
end
local VirtualUser = game:GetService("VirtualUser")
lp.Idled:Connect(function()
	VirtualUser:CaptureController()
	VirtualUser:ClickButton2(Vector2.new())
end)
pcall(firesignal, lp.Idled, 0)
print("anti-afk on")
