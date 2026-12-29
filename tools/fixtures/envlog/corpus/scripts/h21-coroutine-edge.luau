-- Hostile: coroutine edge cases: close, resume dead, wrap errors, yield across pcall,
-- a game-created thread resuming script coroutines, and the script resuming a game thread.
local co = coroutine.create(function()
	getgenv().CoA = 1
	coroutine.yield()
	getgenv().CoB = 2
end)
coroutine.resume(co)
print(coroutine.close(co), coroutine.status(co))
print(coroutine.resume(co))
local w = coroutine.wrap(function() error("wrap boom") end)
print(pcall(w))
local y = coroutine.wrap(function()
	local ok, v = pcall(function() return coroutine.yield("from inside pcall") end)
	writefile("co_pcall.txt", tostring(v))
end)
print(y())
y("resumed value")
local scriptCo = coroutine.create(function(...) writefile("resumed_by_game.txt", tostring(select("#", ...))) end)
local be = Instance.new("BindableEvent")
be.Event:Connect(function() coroutine.resume(scriptCo, 1, 2) end)
be:Fire()
print(coroutine.running(), coroutine.isyieldable())
