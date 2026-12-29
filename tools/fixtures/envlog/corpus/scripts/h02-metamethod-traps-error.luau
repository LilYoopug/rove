-- Hostile: values whose metamethods error. The logger must never call __tostring/__index/__eq/__len
-- on script values (it summarises by raw access), and must not break the script's own pcalls.
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local r = Instance.new("RemoteEvent"); r.Name = "Trap"; r.Parent = RS
-- end fixture
local trapped = 0
local trap = setmetatable({}, {
	__tostring = function() trapped += 1; error("TRAP __tostring called by someone") end,
	__index = function(_, k) trapped += 1; error("TRAP __index " .. tostring(k)) end,
	__newindex = function() trapped += 1; error("TRAP __newindex") end,
	__eq = function() trapped += 1; error("TRAP __eq") end,
	__len = function() trapped += 1; error("TRAP __len") end,
	__call = function() trapped += 1; error("TRAP __call") end,
	__iter = function() trapped += 1; error("TRAP __iter") end,
	__lt = function() trapped += 1; error("TRAP __lt") end,
	__concat = function() trapped += 1; error("TRAP __concat") end,
	__metatable = "locked",
})
local ud = newproxy(true)
getmetatable(ud).__tostring = function() trapped += 1; error("TRAP userdata __tostring") end
getmetatable(ud).__index = function() trapped += 1; error("TRAP userdata __index") end
r:FireServer(trap, ud, {inner = trap})
getgenv().Trap = trap
pcall(setclipboard, trap)
pcall(writefile, "trap.txt", trap)
pcall(request, {Url = "https://example.com/trap", Body = trap, Headers = trap})
print(pcall(print, trap))
print("PROBE|trap_calls_by_others=" .. trapped - 1)
