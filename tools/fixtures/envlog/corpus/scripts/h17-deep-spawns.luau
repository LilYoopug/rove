-- Hostile: 300 nested thread levels (each spawned by the previous one), each making one logged
-- call (R3 flattening, upvalue budget). Each level yields once before spawning the next: nesting
-- task.spawn directly stops near 200 (C stack limit on nested resumes) and chained task.defer
-- near 80 (the re-entrancy limit), as on Roblox.
local n = 0
local function nest(level)
	if level > 300 then
		getgenv().DeepestSpawn = level
		return
	end
	task.spawn(function()
		n += 1
		if level % 50 == 0 then writefile("level_" .. level .. ".txt", tostring(level)) end
		task.wait()
		nest(level + 1)
	end)
end
nest(1)
local t0 = os.clock()
while n < 300 and os.clock() - t0 < 15 do task.wait() end
print("spawned", n, string.format("%.1fs", os.clock() - t0))
