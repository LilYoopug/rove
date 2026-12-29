-- Surface (disables game code): destroys / disables game scripts and disconnects their connections.
-- corpus fixture: a "game" anticheat LocalScript and connection
local ac = Instance.new("LocalScript")
ac.Name = "AntiCheat"
ac.Parent = game:GetService("Players").LocalPlayer:FindFirstChild("PlayerGui")
local be = Instance.new("BindableEvent"); be.Name = "Heartbeat2"; be.Parent = workspace
be.Event:Connect(function() end)
-- end fixture
for _, s in ipairs(game:GetService("Players").LocalPlayer:GetDescendants()) do
	if s:IsA("LocalScript") and s.Name:lower():find("anti") then
		s.Disabled = true
		s.Enabled = false
		s:Destroy()
	end
end
for _, c in ipairs(getconnections(be.Event)) do c:Disconnect() end
print("anticheat gone")
