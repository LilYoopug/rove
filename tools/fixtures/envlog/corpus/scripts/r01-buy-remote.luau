-- Realistic: an auto-buy script that fires a shop remote with arguments.
-- corpus fixture: the sandbox world has no game remotes, so build what a shop game has
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local remotes = RS:FindFirstChild("Remotes") or Instance.new("Folder")
remotes.Name = "Remotes"; remotes.Parent = RS
local buy = remotes:FindFirstChild("Buy") or Instance.new("RemoteEvent")
buy.Name = "Buy"; buy.Parent = remotes
-- end fixture

local Players = game:GetService("Players")
local LocalPlayer = Players.LocalPlayer
local remote = RS:WaitForChild("Remotes"):WaitForChild("Buy")
local items = {"Sword", "Shield", "Potion"}
for i, item in ipairs(items) do
	remote:FireServer(item, i, {source = "corpus", player = LocalPlayer.Name})
	task.wait(0.05)
end
print("bought", #items, "items")
