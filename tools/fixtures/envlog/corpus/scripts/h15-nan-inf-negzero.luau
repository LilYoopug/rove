-- Hostile: special numbers through every sink (R2/R7): NaN, +-inf, -0, huge and tiny floats,
-- integers past 2^53, vectors with NaN components.
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local r = Instance.new("RemoteEvent"); r.Name = "Nums"; r.Parent = RS
-- end fixture
local nan = 0 / 0
local inf = math.huge
r:FireServer(nan, inf, -inf, -0, 0, 2 ^ 53 + 1, 1e308, 5e-324, 0.1 + 0.2)
r:FireServer(Vector3.new(nan, inf, -0), CFrame.new(nan, 0, 0), Color3.new(-0, 2, nan))
getgenv().Nan = nan
getgenv()[1 / 0] = "inf key"
local t = {[-0] = "negzero", [2 ^ 60] = "big"}
r:FireServer(t)
print(nan ~= nan, 1 / -0)
