-- Surface (HttpService on the client): GetAsync / PostAsync / RequestAsync raise on the client.
local HttpService = game:GetService("HttpService")
print(pcall(HttpService.GetAsync, HttpService, "https://pastebin.com/raw/roveCorpus"))
print(pcall(HttpService.PostAsync, HttpService, "https://discord.com/api/webhooks/0/rove-corpus-fake", "{}"))
print(pcall(HttpService.RequestAsync, HttpService, {Url = "https://example.com", Method = "GET"}))
print(HttpService:GenerateGUID(false), HttpService:JSONEncode({a = 1}))
