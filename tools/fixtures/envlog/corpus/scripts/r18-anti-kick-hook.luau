-- Realistic: an anti-kick. Hooks __namecall to swallow Kick, and hooks Kick directly.
local Players = game:GetService("Players")
local lp = Players.LocalPlayer
local old
old = hookmetamethod(game, "__namecall", newcclosure(function(self, ...)
	local method = getnamecallmethod()
	if self == lp and method:lower() == "kick" then
		warn("blocked kick", ...)
		return nil
	end
	return old(self, ...)
end))
local oldKick
oldKick = hookfunction(lp.Kick, newcclosure(function(self, ...)
	if self == lp then return nil end
	return oldKick(self, ...)
end))
lp:Kick("you were kicked (corpus test)")
print("still here", lp.Parent ~= nil)
