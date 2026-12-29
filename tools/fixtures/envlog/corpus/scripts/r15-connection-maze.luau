-- Realistic: signals of every shape: BindableEvent, Changed, property signals, Once, Disconnect, nested connects.
local be = Instance.new("BindableEvent")
local bf = Instance.new("BindableFunction")
local part = Instance.new("Part")
part.Name = "CorpusPart"
part.Parent = workspace
local hits = 0
local c1 = be.Event:Connect(function(n)
	hits += n
	part:GetPropertyChangedSignal("Transparency"):Once(function()
		print("transparency changed", part.Transparency)
	end)
end)
be.Event:Once(function() print("once") end)
part.Changed:Connect(function(prop) if prop == "Name" then print("renamed", part.Name) end end)
workspace.ChildAdded:Connect(function(c) if c.Name == "CorpusChild" then print("child added") end end)
bf.OnInvoke = function(a, b) return a + b end
be:Fire(1)
be:Fire(2)
part.Transparency = 0.5
part.Name = "CorpusPart2"
local child = Instance.new("Folder"); child.Name = "CorpusChild"; child.Parent = workspace
print("invoke", bf:Invoke(2, 3))
c1:Disconnect()
be:Fire(100)
task.wait(0.2)
print("hits", hits, c1.Connected)
