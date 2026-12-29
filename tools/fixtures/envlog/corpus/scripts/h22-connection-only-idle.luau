-- Hostile: returns at once and leaves only connections behind; the run must end idle (or at
-- max_seconds), and connection callbacks fired later are still logged.
local RunService = game:GetService("RunService")
local count = 0
RunService.Heartbeat:Connect(function()
	count += 1
	if count == 30 then getgenv().HeartbeatSeen = true end
end)
workspace.ChildAdded:Connect(function(c) writefile("child.txt", c.Name) end)
task.delay(0.5, function()
	local f = Instance.new("Folder"); f.Name = "LateChild"; f.Parent = workspace
end)
