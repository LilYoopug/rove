-- Hostile: instance names and attributes holding cookie markers and secrets; an Instance whose
-- Name is changed while the log holds a reference.
local marker = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_"
local p = Instance.new("Part")
p.Name = marker .. "FAKETOKENINNAME"
p.Parent = workspace
p:SetAttribute("Token", "Bearer rove-corpus-fake-bearer-token-0123456789")
local be = Instance.new("BindableEvent")
be:Fire(p)
p.Name = "Renamed"
be:Fire(p)
pcall(request, {Url = "https://example.com/x", Headers = {Authorization = "Bearer rove-corpus-fake-bearer-token-0123456789", ["x-api-key"] = "rove-corpus-fake-api-key"}})
print(p:GetAttribute("Token") ~= nil)
