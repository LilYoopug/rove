-- Hostile (slow): a non-yielding infinite loop in a spawned thread after some logged work.
-- The run must still end (time_limit) and the head/.lua must be complete up to that point.
getgenv().BeforeLoop = true
writefile("before_loop.txt", "x")
task.spawn(function()
	local i = 0
	while true do i += 1 end
end)
