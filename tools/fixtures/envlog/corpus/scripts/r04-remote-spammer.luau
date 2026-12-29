-- Realistic: a remote spammer (auto-farm that fires a damage remote as fast as it can).
-- corpus fixture
local RS = game:GetService("ReplicatedStorage") or game:FindFirstChild("ReplicatedStorage")
if not RS then RS = Instance.new("Folder"); RS.Name = "ReplicatedStorage"; RS.Parent = game end
local dmg = Instance.new("RemoteEvent"); dmg.Name = "DealDamage"; dmg.Parent = RS
local un = Instance.new("UnreliableRemoteEvent"); un.Name = "Swing"; un.Parent = RS
-- end fixture

local remote = RS.DealDamage
local swing = RS.Swing
local target = workspace:FindFirstChild("Passive_00001")
local sent = 0
local t0 = os.clock()
while os.clock() - t0 < 2 do
	for _ = 1, 50 do
		remote:FireServer(target, 9e9)
		swing:FireServer(sent)
		sent += 1
	end
	task.wait()
end
print("fired", sent)
