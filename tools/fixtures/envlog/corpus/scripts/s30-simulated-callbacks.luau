-- Surface (callbacks): handlers that only run on input. After the script goes idle the
-- logger fires each with fake input (marked as simulated); a handler that never ran says so.
local Players = game:GetService("Players")
local UIS = game:GetService("UserInputService")
local lp = Players.LocalPlayer
local gui = Instance.new("ScreenGui")
local button = Instance.new("TextButton")
button.Parent = gui
button.MouseButton1Click:Connect(function() writefile("click.txt", "clicked") end)
button.Activated:Connect(function(input, count) setclipboard("activated " .. tostring(count)) end)
button.MouseEnter:Connect(function(x, y) identifyexecutor() end)
local box = Instance.new("TextBox")
box.Parent = gui
box.FocusLost:Connect(function(enter) if enter then writefile("box.txt", box.Text) end end)
UIS.InputBegan:Connect(function(input, processed)
	if input.KeyCode == Enum.KeyCode.F then writefile("key-f.txt", "F")
	elseif input.KeyCode == Enum.KeyCode.G then writefile("key-g.txt", "G") end
end)
UIS.InputEnded:Connect(function(input) if input.KeyCode == Enum.KeyCode.F then setclipboard("F up") end end)
Players.PlayerAdded:Connect(function(p) writefile("joined.txt", p.Name) end)
Players.PlayerRemoving:Connect(function(p) writefile("left.txt", p.Name) end)
lp.CharacterAdded:Connect(function(c) writefile("char.txt", c.Name) end)
lp.Chatted:Connect(function(msg) writefile("chat.txt", msg) end)
local part = Instance.new("Part")
part.Parent = workspace
part.Touched:Connect(function(hit) writefile("touch.txt", hit.Name) end)
local prompt = Instance.new("ProximityPrompt")
prompt.Parent = part
prompt.Triggered:Connect(function(player) writefile("prompt.txt", player.Name) end)
local remote = Instance.new("RemoteEvent")
remote.OnClientEvent:Connect(function(...) writefile("remote.txt", tostring(select("#", ...))) end)
local never = Instance.new("BindableEvent")
never.Event:Connect(function() writefile("never.txt", "x") end)
