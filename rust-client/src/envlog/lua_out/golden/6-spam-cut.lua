-- Rove env log: spam.lua, sandbox, offline, network off (answered 200), 2026-12-29 05:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script spam.lua: 2.0 KB, sha256 ab12cd34ef56. 160,000 events, 1 thread, 3.2 s, ended: script finished.
-- Flags: !! remote spam x2 (Spams a remote), !! file write x1 (Writes files)
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.
-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over.

local lineDrawing = Drawing.new("Line") -- L6
for _ = 1, 3 do print("tick") end -- x3, L9
for _ = 1, 5000 do game:GetService("ReplicatedStorage"):FindFirstChild("Click"):FireServer("click", 1) end -- x5000, L3 !! remote spam, remote
lineDrawing.From = Vector2.new(100.5, 200.25) -- L7 x3600 (last value shown)

-- ===== cut: event cap 100,000 reached at seq 100001 (kept 100,000 of 160,000 events) =====
-- Most frequent after the cut: Click:FireServer x59,000
-- Counted after the cut: Click:FireServer (remote spam) x59,000, writefile (file write) x1
-- Flagged events after the cut (1), in order:
writefile("log.txt", "clicked 9000 times") -- L12 thread 1 !! file write

-- ===== summary =====
-- Quiet calls (counted, not shown): math.random x12,000, Vector2.new x7,200
-- Busiest lines: L3 x5,000
-- End of log: script finished after 3.2 s.
