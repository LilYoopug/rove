-- Realistic: a Drawing ESP that updates boxes on every Heartbeat for ~6 seconds.
-- Expected: property writes fold into Repeat; head stays small.
local RunService = game:GetService("RunService")
local Players = game:GetService("Players")
local camera = workspace.CurrentCamera
local boxes = {}
local targets = {}
for i = 0, 9 do
	local p = workspace:FindFirstChild(string.format("Passive_%05d", i))
	if p then table.insert(targets, p) end
end
for i, part in ipairs(targets) do
	local box = Drawing.new("Square")
	box.Thickness = 1
	box.Filled = false
	box.Color = Color3.new(1, 0, 0)
	local text = Drawing.new("Text")
	text.Size = 13
	text.Center = true
	text.Outline = true
	boxes[i] = {box = box, text = text, part = part}
end
local frames = 0
local conn
conn = RunService.Heartbeat:Connect(function()
	frames += 1
	for _, e in ipairs(boxes) do
		local pos, onScreen = Vector3.zero, true
		if camera then
			local ok, v, vis = pcall(camera.WorldToViewportPoint, camera, e.part.Position)
			if ok then pos, onScreen = v, vis end
		end
		e.box.Visible = onScreen
		e.box.Position = Vector2.new(pos.X - 20, pos.Y - 20)
		e.box.Size = Vector2.new(40, 40)
		e.text.Position = Vector2.new(pos.X, pos.Y - 30)
		e.text.Text = e.part.Name .. " " .. math.floor((pos.Z or 0)) .. "m"
		e.text.Visible = onScreen
	end
end)
task.delay(6, function()
	conn:Disconnect()
	for _, e in ipairs(boxes) do e.box:Remove(); e.text:Remove() end
	print("esp frames", frames)
end)
