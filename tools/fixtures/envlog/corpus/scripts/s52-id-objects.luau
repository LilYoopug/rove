-- Surface: every object its own variable, whatever its name or path (owner, 30 Dec):
-- two unnamed BindableEvents, a clone next to its original, three buttons in one ScreenGui.
local a = Instance.new("BindableEvent")
local b = Instance.new("BindableEvent")
a:Fire("first")
b:Fire("second")
local cfg = Instance.new("Folder")
cfg.Name = "Cfg"
cfg.Parent = workspace
local copy = cfg:Clone()
copy.Parent = workspace
copy:SetAttribute("Copy", true)
cfg:SetAttribute("Copy", false)
local gui = Instance.new("ScreenGui")
for i = 1, 3 do
	local btn = Instance.new("TextButton")
	btn.Text = "Button " .. i
	btn.Parent = gui
end
gui.Parent = game:GetService("Players").LocalPlayer:WaitForChild("PlayerGui")
for _, btn in ipairs(gui:GetChildren()) do
	btn.Visible = false
end
