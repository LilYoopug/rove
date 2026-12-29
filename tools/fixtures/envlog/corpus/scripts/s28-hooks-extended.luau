-- Surface (hooks, the less common ones): restorefunction, hooksignal/restoresignal,
-- isfunctionhooked, a hook on FireServer itself (tamper) and on Kick via the method value.
local re = Instance.new("RemoteEvent")
local oldFire
oldFire = hookfunction(re.FireServer, function(self, ...) return oldFire(self, "x", ...) end)
re:FireServer(1)
if restorefunction then pcall(restorefunction, re.FireServer) end
local be = Instance.new("BindableEvent")
be.Event:Connect(function(v) print("handler", v) end)
if hooksignal then
	pcall(hooksignal, be.Event, function(info, ...) return true, "changed" end)
	be:Fire("orig")
	if restoresignal then pcall(restoresignal, be.Event) end
end
print(isfunctionhooked and pcall(isfunctionhooked, re.FireServer))
