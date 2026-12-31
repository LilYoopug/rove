-- Rove env log: threads.lua, sandbox, offline, network off (answered 200), 2026-12-29 05:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script threads.lua: 2.0 KB, sha256 ab12cd34ef56. 18 events, 6 threads, 3.2 s, ended: script finished.
-- Flags: none
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.
-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over.

local heartbeatConn = game:GetService("RunService").Heartbeat:Connect(function(dt) -- L4
	-- L6 reads Workspace.CurrentCamera.CFrame --> CFrame(0, 10, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1)
	print("beat") -- L7
	-- (ran 2 more times with the same calls)
end)
local co = coroutine.create(function(a) -- L12 thread 6
	coroutine.yield(2) -- L13
	-- L14 thread 6 returned "done"
end)
coroutine.resume(co, 1) -- L15 resumes thread 6
coroutine.resume(co) -- L16 resumes thread 6
task.delay(2.5, function() -- L20 thread 7
	-- L21 !! error (uncaught, thread 7 ended): attempt to index nil with 'Humanoid' (at line 21)
end)
heartbeatConn:Disconnect() -- L30

-- ===== summary =====
-- Threads: 5 besides the script's own (3 callback, 1 coroutine.create, 1 task.delay)
-- End of log: script finished after 3.2 s.
