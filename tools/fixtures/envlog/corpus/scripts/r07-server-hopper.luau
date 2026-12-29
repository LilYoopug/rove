-- Realistic: a server hopper. Fetches the public server list, queues itself to rerun
-- after the teleport, and teleports to another job.
local HttpService = game:GetService("HttpService")
local TeleportService = game:GetService("TeleportService")
local Players = game:GetService("Players")
local placeId = game.PlaceId
if placeId == 0 then placeId = 1818 end -- studio/sandbox fallback some hoppers carry
local url = ("https://games.roblox.com/v1/games/%d/servers/Public?sortOrder=Asc&limit=100"):format(placeId)
local body = game:HttpGet(url)
local ok, data = pcall(HttpService.JSONDecode, HttpService, body)
local target = "00000000-0000-0000-0000-000000000000"
if ok and type(data) == "table" and data.data then
	for _, s in ipairs(data.data) do
		if s.id ~= game.JobId and s.playing < s.maxPlayers then target = s.id break end
	end
end
local qot = queue_on_teleport or (syn and syn.queue_on_teleport) or queueonteleport
qot([[loadstring(game:HttpGet("https://raw.githubusercontent.com/rove-corpus/fake/main/hop.lua"))()]])
TeleportService:TeleportToPlaceInstance(placeId, target, Players.LocalPlayer)
task.wait(1)
TeleportService:Teleport(placeId)
