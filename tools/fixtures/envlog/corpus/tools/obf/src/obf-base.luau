-- Source of the obfuscator samples s70-s79 (tools/obf/README.md): the shapes a protected hub
-- script has, small enough that every obfuscated form stays a reasonable corpus file.
-- Each OBF_ tag prints once; the generated forms must print the same lines.
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local HttpService = game:GetService("HttpService")
local lp = Players.LocalPlayer
print("OBF_01 start", lp.Name)

-- upvalue-boxed state: a counter closure and a shared table
local function counter()
	local n = 0
	return function(step)
		n = n + (step or 1)
		return n
	end
end
local tick = counter()
tick() tick(2)
print("OBF_02 counter", tick())

-- method calls (the VMs call them through their values)
local gui = Instance.new("ScreenGui")
gui.Name = "ObfGui"
local frame = Instance.new("Frame")
frame.Size = UDim2.new(0, 220, 0, 90)
frame.Parent = gui
local button = Instance.new("TextButton")
button.Name = "Go"
button.Text = "Go"
button.Parent = frame
gui.Parent = lp:WaitForChild("PlayerGui")
print("OBF_03 gui", gui:GetFullName())

-- a click handler (the sandbox simulates the click)
local clicks = 0
button.MouseButton1Click:Connect(function()
	clicks = clicks + 1
	print("OBF_04 clicked", clicks)
end)

-- an __index hook that passes reads on (it runs in every form: the VMs index too)
local old
old = hookmetamethod(game, "__index", function(self, key)
	if self == gui and key == "Name" then
		print("OBF_05 hook saw", key)
	end
	return old(self, key)
end)
print("OBF_06 after hook", gui.Name)

-- errors: caught, re-raised by a wrapper, an error object
local ok, err = pcall(function()
	error("OBF_07 boom")
end)
print("OBF_08 caught", ok, (tostring(err):gsub("^.-:%d+: ", "")))
local function rethrow(f)
	local ok2, e2 = pcall(f)
	if not ok2 then
		error("wrapped: " .. tostring(e2), 0)
	end
end
local ok3, e3 = pcall(rethrow, function() error("OBF_09 inner", 0) end)
print("OBF_10 rethrown", ok3, e3)
local ok4, e4 = pcall(function() error({code = 42}) end)
print("OBF_11 error object", ok4, type(e4), e4.code)

-- a spawned task and a heartbeat connection that disconnects itself
task.spawn(function()
	print("OBF_12 spawned")
end)
local beats = 0
local conn
conn = RunService.Heartbeat:Connect(function()
	beats = beats + 1
	if beats >= 3 then
		conn:Disconnect()
		print("OBF_13 heartbeat done", beats)
	end
end)

-- a loader: fetched code compiled and run, plus a literal chunk
local body = game:HttpGet("https://example.com/")
print("OBF_14 fetched", #body > 0)
local chunk = loadstring("return 6 * 7")
print("OBF_15 chunk", chunk())

-- persistence and env
getgenv().ObfLoaded = true
local data = HttpService:JSONEncode({user = lp.Name, clicks = clicks})
writefile("obf_state.json", data)
print("OBF_16 saved", isfile("obf_state.json"))

-- a hot loop (must stay fast under the logger)
local acc = 0
for i = 1, 20000 do
	acc = (acc + i * 7) % 1000003
end
print("OBF_17 loop", acc)
task.wait(0.2)
print("OBF_18 end")
