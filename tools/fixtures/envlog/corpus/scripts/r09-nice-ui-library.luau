-- Realistic and harmless: a small UI library in PlayerGui with tweens. Expected: no flags.
local Players = game:GetService("Players")
local TweenService = game:GetService("TweenService")
local Library = {}
Library.__index = Library
function Library.new(title)
	local self = setmetatable({}, Library)
	local pg = Players.LocalPlayer:WaitForChild("PlayerGui")
	self.gui = Instance.new("ScreenGui")
	self.gui.Name = "NiceLib"
	self.gui.Parent = pg
	self.main = Instance.new("Frame")
	self.main.Size = UDim2.fromOffset(250, 150)
	self.main.Parent = self.gui
	local label = Instance.new("TextLabel")
	label.Text = title
	label.Size = UDim2.new(1, 0, 0, 24)
	label.Parent = self.main
	return self
end
function Library:Toggle(name, default, cb)
	local b = Instance.new("TextButton")
	b.Text = name .. ": " .. tostring(default)
	b.Size = UDim2.new(1, 0, 0, 24)
	b.Parent = self.main
	local state = default
	b.Activated:Connect(function()
		state = not state
		b.Text = name .. ": " .. tostring(state)
		cb(state)
	end)
	return b
end
local ui = Library.new("Nice Library")
ui:Toggle("Dark mode", true, function(v) print("dark", v) end)
TweenService:Create(ui.main, TweenInfo.new(0.3, Enum.EasingStyle.Quad), {BackgroundTransparency = 0.2}):Play()
local sum = 0
for i = 1, 100 do sum += math.sqrt(i) end
print(string.format("ready %.2f", sum))
