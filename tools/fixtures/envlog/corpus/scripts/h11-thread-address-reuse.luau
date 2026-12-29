-- Hostile: 10,000 short threads in one resume with forced GC so thread addresses get reused (H11).
-- Every event must carry the tid of the thread that made it.
local lp = game:GetService("Players").LocalPlayer
local results = 0
for i = 1, 10000 do
	task.spawn(function()
		if i % 1000 == 0 then
			getgenv()["thread_" .. i] = lp.Name
		end
		results += 1
	end)
	if i % 500 == 0 then
		-- churn the heap so the GC frees dead threads (collectgarbage("step") is not allowed)
		for _ = 1, 50 do local junk = table.create(512, i) end
	end
end
for i = 1, 200 do
	local co = coroutine.create(function() writefile("t" .. (i % 3) .. ".txt", tostring(i)) end)
	coroutine.resume(co)
	co = nil
end
print("threads", results)
