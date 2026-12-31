-- Owner items of 31 Dec (envteam E1): a kick reason from a reply body,
-- a loop whose numbers move by their own steps, the Workspace service's name.
local Workspace = game:GetService("Workspace")
print("S99 start", Workspace.Name)
for i = 1, 20 do
	print("row", i, i * 3 + 1)
end
local HttpService = game:GetService("HttpService")
local body = game:HttpGet("https://auth.example.com/v4/check?key=abc")
local ok = pcall(function()
	return HttpService:JSONDecode(body)
end)
print("S99 parsed", ok)
if not ok then
	warn("Auth Error", body)
	game:GetService("Players").LocalPlayer:Kick(body)
end
print("S99 end", Workspace.Name)
