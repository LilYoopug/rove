-- Surface: every name the .lua uses is defined (owner, 30 Dec: R.fn0 and R.gameFunction were
-- used but never set), and a connection its own handler disconnects is declared first
-- (`local conn` then `conn = ...`).
local mt = getrawmetatable(game)
local nc = mt.__namecall
setnamecallmethod("GetService")
print(nc(game, "Players"))
local e = Instance.new("BindableEvent")
local conn
conn = e.Event:Connect(function(msg)
	print("got", msg)
	conn:Disconnect()
end)
e:Fire("once")
local old
old = hookfunction(getgenv().identifyexecutor, function(...)
	return old(...)
end)
print(identifyexecutor())
