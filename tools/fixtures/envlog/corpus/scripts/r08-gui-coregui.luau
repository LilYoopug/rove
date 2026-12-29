-- Realistic: an exploit hub GUI injected into CoreGui / gethui with buttons wired to actions.
local UIS = game:GetService("UserInputService")
local root = (gethui and gethui()) or game:GetService("CoreGui")
local gui = Instance.new("ScreenGui")
gui.Name = "CorpusHub"
gui.ResetOnSpawn = false
gui.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
if syn and syn.protect_gui then syn.protect_gui(gui) end
gui.Parent = root
local frame = Instance.new("Frame")
frame.Size = UDim2.new(0, 300, 0, 200)
frame.Position = UDim2.fromScale(0.5, 0.5)
frame.AnchorPoint = Vector2.new(0.5, 0.5)
frame.BackgroundColor3 = Color3.fromRGB(25, 25, 30)
frame.Parent = gui
local corner = Instance.new("UICorner", frame)
corner.CornerRadius = UDim.new(0, 8)
local buttons = {"Speed", "Fly", "ESP", "Close"}
for i, label in ipairs(buttons) do
	local b = Instance.new("TextButton")
	b.Name = label
	b.Text = label
	b.Size = UDim2.new(1, -20, 0, 36)
	b.Position = UDim2.new(0, 10, 0, 10 + (i - 1) * 44)
	b.Parent = frame
	b.MouseButton1Click:Connect(function()
		print("clicked", label)
		if label == "Close" then gui:Destroy() end
	end)
end
UIS.InputBegan:Connect(function(input, processed)
	if not processed and input.KeyCode == Enum.KeyCode.RightShift then
		frame.Visible = not frame.Visible
	end
end)
