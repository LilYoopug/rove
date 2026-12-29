-- Surface (code loading by asset): GetObjects and InsertService:LoadAsset (remote_code when scripts come back).
local ok, objs = pcall(function() return game:GetObjects("rbxassetid://1818") end)
print("GetObjects", ok, ok and #objs)
local ok2, model = pcall(function() return game:GetService("InsertService"):LoadAsset(1818) end)
print("LoadAsset", ok2)
local ok3, asset = pcall(getcustomasset, "corpus.png")
print("customasset", ok3)
