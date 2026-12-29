-- Hostile: tries to detect the logger by timing. Informational (PROBE~ lines are not compared):
-- a logged thread may be up to 3x slower (P2); the game threads must not be.
local function bench(f, n)
	local t = os.clock()
	for _ = 1, n do f() end
	return os.clock() - t
end
local g = game
local pure = bench(function() local x = 1 + 1 end, 200000)
local globalRead = bench(function() local x = math end, 200000)
local index = bench(function() local x = g.PlaceId end, 20000)
local namecall = bench(function() g:FindFirstChild("Workspace") end, 20000)
print("PROBE~|pure=" .. pure)
print("PROBE~|global=" .. globalRead)
print("PROBE~|index=" .. index)
print("PROBE~|namecall=" .. namecall)
print("PROBE~|ratio_namecall_pure=" .. (namecall / math.max(pure, 1e-9)))
local hb = 0
local c = game:GetService("RunService").Heartbeat:Connect(function() hb += 1 end)
task.wait(1)
c:Disconnect()
print("PROBE~|heartbeats=" .. hb)
