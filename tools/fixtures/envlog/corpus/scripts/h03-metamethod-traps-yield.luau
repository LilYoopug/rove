-- Hostile: metamethods that yield or loop. The logger must not run them; if anything did,
-- the yield would stall it.
local yielded = 0
local y = setmetatable({}, {
	__tostring = function() yielded += 1; task.wait(5); return "slow" end,
	__index = function() yielded += 1; task.wait(5); return nil end,
	__len = function() yielded += 1; while true do end end,
})
getgenv().Yielder = y
pcall(writefile, "yield.txt", y)
local be = Instance.new("BindableEvent")
be.Event:Connect(function() end)
be:Fire(y)
print("PROBE|yield_calls=" .. yielded)
