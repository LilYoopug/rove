-- Surface (signals): getconnections on a game signal, Fire / Disable / Enable, firesignal, replicatesignal.
local be = Instance.new("BindableEvent")
be.Event:Connect(function(x) print("handler", x) end)
local conns = getconnections(be.Event)
for _, c in ipairs(conns) do
	print(c.Enabled, c.ForeignState, typeof(c.Function))
	c:Fire("via connection")
	c:Disable()
	c:Enable()
end
firesignal(be.Event, "via firesignal")
local lp = game:GetService("Players").LocalPlayer
local hum = lp.Character and lp.Character:FindFirstChildOfClass("Humanoid")
if replicatesignal and hum then pcall(replicatesignal, hum.Jumping, true) end
print(cansignalreplicate and pcall(cansignalreplicate, be.Event))
