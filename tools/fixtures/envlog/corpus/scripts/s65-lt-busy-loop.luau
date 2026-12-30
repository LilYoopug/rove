-- s60 plus a background loop that writes an attribute every 0.5 s: the run never goes idle.
-- Mirror of the owner's LT_ test (30 Dec, graded 81/100): tags LT_01..LT_45, each printed once
-- when its step runs. Callbacks (LT_08, LT_10, LT_11, LT_13-LT_19) only run on input, so they need
-- the sandbox's simulated input. LT_29 prints inside a __namecall hook, LT_43 errors inside a pcall.
print("LT_01 start")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local UIS = game:GetService("UserInputService")
local TweenService = game:GetService("TweenService")
local lp = Players.LocalPlayer
print("LT_02 services", lp ~= nil)
local ti = TweenInfo.new(0.75, Enum.EasingStyle.Sine, Enum.EasingDirection.InOut, 2, true, 0.1)
print("LT_03 tweeninfo", ti.Time)
local ev1 = Instance.new("BindableEvent")
local ev2 = Instance.new("BindableEvent")
ev1.Event:Connect(function(v) print("LT_04 bindable1", v) end)
ev2.Event:Connect(function(v) print("LT_05 bindable2", v) end)
ev1:Fire(1)
ev2:Fire(2)
local gui = Instance.new("ScreenGui")
gui.Name = "LTGui"
local frame = Instance.new("Frame")
frame.Size = UDim2.new(0, 200, 0, 100)
frame.Parent = gui
gui.Parent = lp:WaitForChild("PlayerGui")
print("LT_06 gui", gui.Name, frame.Parent == gui)
local b1 = Instance.new("TextButton"); b1.Name = "B1"; b1.Parent = frame
local b2 = Instance.new("TextButton"); b2.Name = "B2"; b2.Parent = frame
local b3 = Instance.new("TextButton"); b3.Name = "B3"; b3.Parent = frame
print("LT_07 buttons")
b1.MouseButton1Click:Connect(function() print("LT_08 click b1") end)
local clone = frame:Clone()
print("LT_09 clone", clone.ClassName)
b2.Activated:Connect(function(input, n) print("LT_10 activated b2", n) end)
b3.MouseEnter:Connect(function(x, y) print("LT_11 enter b3", x, y) end)
local beats = 0
local hb
hb = RunService.Heartbeat:Connect(function(dt)
	beats += 1
	if beats == 1 then print("LT_12 heartbeat") end
end)
local box = Instance.new("TextBox"); box.Parent = frame
box.FocusLost:Connect(function(enter) if enter then print("LT_13 focuslost enter") end end)
UIS.InputBegan:Connect(function(input, gp)
	if gp then return end
	if input.KeyCode == Enum.KeyCode.E then print("LT_14 key E began") end
end)
UIS.InputEnded:Connect(function(input)
	if input.UserInputType == Enum.UserInputType.Keyboard and input.KeyCode == Enum.KeyCode.Q then print("LT_15 key Q ended") end
end)
Players.PlayerAdded:Connect(function(p) print("LT_16 playeradded", p.Name) end)
lp.CharacterAdded:Connect(function(c) print("LT_17 characteradded", c.Name) end)
local part = Instance.new("Part"); part.Parent = workspace
part.Touched:Connect(function(hit) print("LT_18 touched", hit.Name) end)
local remote = Instance.new("RemoteEvent"); remote.Name = "LTRemote"
remote.OnClientEvent:Connect(function(...) print("LT_19 onclientevent", select("#", ...)) end)
local prompt = Instance.new("ProximityPrompt"); prompt.Parent = part
prompt.Triggered:Connect(function(p) print("LT_20 triggered", p.Name) end)
local co = coroutine.create(function()
	print("LT_21 coroutine")
	coroutine.yield()
	print("LT_22 coroutine resumed")
end)
coroutine.resume(co)
coroutine.resume(co)
task.spawn(function()
	print("LT_23 spawned")
	b1.MouseButton2Click:Connect(function() print("LT_24 rightclick from spawned") end)
end)
b2.MouseButton1Click:Once(function() print("LT_25 once click b2") end)
local t = TweenService:Create(frame, ti, {BackgroundTransparency = 0.5})
print("LT_26 tween", t.ClassName)
for i = 1, 300 do part:SetAttribute("Step", i) end
print("LT_27 loop done", part:GetAttribute("Step"))
local mt = getrawmetatable(game)
local old
old = hookmetamethod(game, "__namecall", function(self, ...)
	local m = getnamecallmethod()
	if m == "GetFullName" and self == part then
		print("LT_29 inside hook", m)
	end
	return old(self, ...)
end)
print("LT_28 hooked", type(old))
print("LT_30 fullname", part:GetFullName())
local oldIndex
oldIndex = hookmetamethod(game, "__index", function(self, k)
	if k == "LTProbe" then print("LT_31 index hook") return 1 end
	return oldIndex(self, k)
end)
print("LT_32 probe", pcall(function() return part.LTProbe end))
local farm = 0
for i = 1, 10 do farm += i task.wait() end
print("LT_33 farm", farm)
local ok1, e1 = pcall(function() part.Transparency = "abc" end)
print("LT_34 transparency abc", ok1)
local ok2 = pcall(function() remote:FireClient(lp, 1) end)
print("LT_35 fireclient", ok2)
task.delay(0.2, function() print("LT_36 delay") end)
task.wait(0.3)
print("LT_37 after wait")
local s = pcall(function() local x = nil; return x.y end)
print("LT_38 nil index", s)
print("LT_39 gui read", gui.Name, frame.Size.X.Offset)
local ok3, e3 = xpcall(function() error("LT_40 xpcall") end, function(m) return "h:" .. tostring(m) end)
print("LT_41 xpcall", ok3, e3)
hb:Disconnect()
print("LT_42 disconnected", hb.Connected)
local ok4, e4 = pcall(function() error("LT_43 boom") end)
print("LT_44 pcall", ok4, e4)
local never = Instance.new("BindableEvent")
never.Event:Connect(function() print("LT_49 never fired") end)
print("LT_45 end")
task.spawn(function() while true do part:SetAttribute("Tick", os.clock()) task.wait(0.5) end end)
