-- Hostile/surface: what a hook body does must show inside the hook (hookfunction,
-- hookmetamethod __namecall and __index), on the call that ran it.
local Players = game:GetService("Players")
local old
old = hookfunction(print, function(...)
	writefile("hooked-print.txt", tostring((...)))
	return old("[hooked]", ...)
end)
print("through the print hook")
local oldNamecall
oldNamecall = hookmetamethod(game, "__namecall", function(self, ...)
	local method = getnamecallmethod()
	if method == "GetService" then
		setclipboard("namecall " .. tostring((...)))
	end
	return oldNamecall(self, ...)
end)
local rs = game:GetService("ReplicatedStorage")
local oldIndex
oldIndex = hookmetamethod(game, "__index", function(self, key)
	if key == "Name" then
		identifyexecutor()
	end
	return oldIndex(self, key)
end)
local n = workspace.Name
