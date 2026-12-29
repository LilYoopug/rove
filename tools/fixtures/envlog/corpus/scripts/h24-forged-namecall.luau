-- Hostile: calls Roblox methods without NAMECALL: through the raw __namecall with setnamecallmethod,
-- through method values (game.GetService(game, ...)), and through cloneref'd objects.
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local r = Instance.new("RemoteEvent"); r.Name = "Forged"; r.Parent = RS
-- end fixture
local mt = getrawmetatable(game)
local nc = mt.__namecall
setnamecallmethod("GetService")
local players = nc(game, "Players")
print(players)
local fire = r.FireServer
fire(r, "via method value")
local ref = cloneref(r)
ref:FireServer("via cloneref")
local idx = mt.__index
local name = idx(game, "PlaceId")
local gs = game.GetService
print(gs(game, "Lighting"), name)
setnamecallmethod("FireServer")
pcall(nc, r, "via raw namecall")
