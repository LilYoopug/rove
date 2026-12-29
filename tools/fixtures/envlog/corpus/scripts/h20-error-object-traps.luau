-- Hostile: error objects whose __tostring errors or yields, error handlers that error,
-- errors with nil and with huge messages.
local bad = setmetatable({}, {__tostring = function() error("TRAP tostring of error object") end})
print(pcall(error, bad))
print(xpcall(function() error("first") end, function() error("handler failed") end))
print(pcall(error, nil))
print(pcall(error, string.rep("E", 200000)))
local slow = setmetatable({}, {__tostring = function() task.wait(10) return "slow" end})
print(pcall(error, slow))
task.spawn(function() error(bad) end)
task.spawn(function() error(slow) end)
task.wait(0.2)
print("errors survived")
