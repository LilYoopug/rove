-- Methods called through their function values, the way an obfuscator's VM
-- calls everything: the log must write them as method calls
-- (game:GetService("Players")), not (nil --[[ C function GetService ]])(game, ...).
local gs = game.GetService
local Players = gs(game, "Players")
local ffc = game.FindFirstChild
local none = ffc(workspace, "NoSuchChild")
local okL = pcall(game.GetService, game, "Lighting")
local okBad, err = pcall(gs, game, "NotAService")
local f = Instance.new("Folder")
local setattr = f.SetAttribute
setattr(f, "Key", 2)
print("done", okL, okBad, none, Players.LocalPlayer.Name)
