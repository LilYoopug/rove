-- Realistic: a remote spy-style __namecall hook, then the script's own FireServer goes through it.
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local r = Instance.new("RemoteEvent"); r.Name = "Chat"; r.Parent = RS
-- end fixture
local seen = {}
local old
old = hookmetamethod(game, "__namecall", function(self, ...)
	local m = getnamecallmethod()
	if m == "FireServer" then
		table.insert(seen, {self.Name, ...})
		return old(self, "modified", select(2, ...))
	end
	return old(self, ...)
end)
RS.Chat:FireServer("hello", 1)
RS.Chat:FireServer("world", 2)
print("spied", #seen)
