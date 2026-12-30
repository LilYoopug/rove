-- Surface: one id per function, never reused (owner, 30 Dec: code from one function showed up
-- inside another). Each handler runs once, is dropped and collected, and the next one may be
-- made at the same address: each Connect must still show its own handler's one run.
for i = 1, 30 do
	local e = Instance.new("BindableEvent")
	local c = e.Event:Connect(function() print("handler", i) end)
	e:Fire()
	task.wait()
	c:Disconnect()
	e:Destroy()
	local junk = {}
	for k = 1, 20000 do junk[k] = {k} end
	junk = nil
	task.wait()
end
local co = coroutine.wrap(function() print("in the coroutine") end)
co()
