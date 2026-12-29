-- Hostile: cyclic and shared tables passed to remotes, request bodies and getgenv.
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local r = Instance.new("RemoteEvent"); r.Name = "Cycle"; r.Parent = RS
-- end fixture
local a = {name = "a"}
local b = {name = "b", a = a}
a.b = b
a.self = a
local shared1 = {1, 2, 3}
local holder = {x = shared1, y = shared1, z = {shared1, a}}
setmetatable(a, {__index = a, __metatable = a})
r:FireServer(a, holder, a)
getgenv().Cycle = a
local deep = {}
local cur = deep
for i = 1, 50 do cur.next = {i = i, back = deep}; cur = cur.next end
r:FireServer(deep)
pcall(request, {Url = "https://example.com/cycle", Method = "POST", Body = a})
print("cyclic sent")
