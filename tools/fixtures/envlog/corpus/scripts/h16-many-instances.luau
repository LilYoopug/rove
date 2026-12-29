-- Hostile: creates 10,000 instances in a deep-ish tree and names them, then passes them around.
local root = Instance.new("Folder")
root.Name = "CorpusMany"
root.Parent = workspace
local last
for i = 1, 100 do
	local f = Instance.new("Folder")
	f.Name = "Group" .. i
	f.Parent = root
	for j = 1, 99 do
		local v = Instance.new("IntValue")
		v.Name = "V" .. j
		v.Value = i * j
		v.Parent = f
		last = v
	end
end
local be = Instance.new("BindableEvent")
be:Fire(root:GetDescendants())
be:Fire(last)
print(#root:GetDescendants(), last:GetFullName())
root:Destroy()
