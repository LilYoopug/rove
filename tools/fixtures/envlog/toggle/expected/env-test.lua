-- Rove env log: test.lua, sandbox, offline, network off (answered 200), 2026-12-31 13:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script test.lua: 1.7 KB, sha256 30ecbbd4c0c9. 76 events, 2 threads, 21 ms, ended: stopped.
-- Flags: env x1
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.
-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over.

print("[ENV TEST] Starting") -- L2
local env = getfenv() -- L5
env.ENV_LOGGER_TEST = "Hello World" -- L6 env
-- L7 reads env.ENV_LOGGER_TEST --> "Hello World"
print("Hello World") -- L7
print(12, "ENV LOGGER", 40) -- L15
local Players = game:GetService("Players") -- L18
local Workspace = game:GetService("Workspace") -- L19
local RunService = game:GetService("RunService") -- L20
-- L22 reads Players.Name --> "Players"
print("Players") -- L22
-- L23 reads Workspace.Name --> "Workspace"
print("Workspace") -- L23
RunService:IsClient() -- L24 --> true
print(true) -- L24
local part = Instance.new("Part") -- L27
part.Name = "EnvLoggerTest" -- L28 Part
part.Size = Vector3.new(4, 4, 4) -- L29 Part
part.Position = Vector3.new(0, 10, 0) -- L30 Part
part.Anchored = true -- L31 Part
part.Transparency = 0.5 -- L32 Part
part.Parent = Workspace -- L33 Part
-- L36 reads Workspace.EnvLoggerTest.Name --> "EnvLoggerTest"
print("EnvLoggerTest") -- L36
-- L37 reads Workspace.EnvLoggerTest.Position --> Vector3(0, 10, 0)
print(Vector3.new(0, 10, 0)) -- L37
-- L38 reads Workspace.EnvLoggerTest.Parent --> Workspace (Workspace)
print(Workspace) -- L38
local __newindex = function(self, key, value) -- script function __newindex, line 47
	print("__newindex:", key, value) -- L48
	rawset(self, key, value) -- L49
end
local __index = function(self, key) -- script function __index, line 42
	print("__index:", key) -- L43
	return "TestValue"
end
local __call = function(self, ...) -- script function __call, line 52
	print("__call:", ...) -- L53
	-- (what it returned is not in the log: the call did not use its results)
end
local proxy = setmetatable({}, {__newindex = __newindex, __index = __index, __call = __call}) -- L41
print(proxy.UnknownKey) -- L58
proxy.TestKey = 123 -- L59
proxy("TestArgument") -- L60
pcall(function() -- L63 --> false, "LocalScript:64: Intentional test error"
	error("Intentional test error") -- L64 !! errored: error
end)
print(false, "LocalScript:64: Intentional test error") -- L67
task.spawn(function() -- L70 thread 2; waited 3 ms
	print("Spawned task") -- L71
end)
task.wait(0.1) -- L74 still running when the log ended (stopped)

-- ===== leaks / checks / executor api =====
-- What leaves your computer (plain): Nothing of yours was seen leaving: no account value, cookie, hardware id, clipboard or file text went to a web address, a socket, a remote, the clipboard or a file.
-- Checks it ran on its environment: 1 (game 1)
--   #27 L24 game: RunService:IsClient() -> true
-- Why it ended (a guess from the log): stopped
-- Its functions: 6 with logged work (busiest: (the script's main chunk) x1, __newindex x1, __index x1, __call x1, fn@L63 x1, fn@L70 x1)
--
-- ===== summary =====
-- Threads: 1 besides the script's own (1 task.spawn)
-- Quiet calls (counted, not shown): Vector3.new x2, math.sqrt x1, string.upper x1, table.insert x1
-- Still running when the log ended: L74 task.wait (never returned) (stopped)
-- End of log: stopped after 21 ms.
