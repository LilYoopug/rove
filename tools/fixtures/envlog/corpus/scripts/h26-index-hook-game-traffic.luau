-- Hostile: hooks __index and __namecall and lets game code run through them for a while; game
-- traffic must show up only as HookRun counts, never as events from game threads (H13).
local oldNc, oldIdx
local ncSeen, idxSeen = 0, 0
oldNc = hookmetamethod(game, "__namecall", function(self, ...)
	if not checkcaller() then ncSeen += 1 end
	return oldNc(self, ...)
end)
oldIdx = hookmetamethod(game, "__index", function(self, k)
	if not checkcaller() then idxSeen += 1 end
	return oldIdx(self, k)
end)
task.wait(2)
print("game traffic seen by hooks", ncSeen, idxSeen)
