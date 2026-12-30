-- Remote server-only methods answer as on a real 0.751 client (read on one,
-- 30 Dec 2026): outside the DataModel FireClient / FireAllClients return
-- nothing; in it they raise; FireClient reads its player first;
-- InvokeClient is always "Argument 1 missing or nil".
local lp = game:GetService("Players").LocalPlayer
local function c(name, f)
	local ok, err = pcall(f)
	print(name, ok and "ok" or tostring(err))
end
local function new(cls, parent) local x = Instance.new(cls) x.Parent = parent return x end
c("F1", function() new("RemoteEvent"):FireClient(lp) end)
c("F1b", function() new("RemoteEvent"):FireClient(nil) end)
c("F1c", function() new("RemoteEvent"):FireClient() end)
c("A9", function() new("RemoteEvent"):FireClient(5) end)
c("F2", function() new("RemoteEvent", workspace):FireClient(lp) end)
c("F4", function() new("RemoteEvent"):FireAllClients() end)
c("A4", function() new("RemoteEvent", workspace):FireAllClients() end)
c("A1", function() new("UnreliableRemoteEvent"):FireAllClients(1) end)
c("A5", function() new("UnreliableRemoteEvent", workspace):FireClient(lp) end)
c("A2", function() return new("RemoteFunction"):InvokeClient(lp) end)
local gone = new("RemoteEvent", workspace)
gone:Destroy()
c("A13", function() gone:FireClient(lp) end)
-- What the real client does not raise on: a string Transparency only warns.
c("T1", function() Instance.new("Part").Transparency = "abc" end)
