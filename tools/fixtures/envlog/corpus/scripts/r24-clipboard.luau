-- Realistic: copies a Discord invite (and the player's id) to the clipboard, then reads it back.
local lp = game:GetService("Players").LocalPlayer
setclipboard("https://discord.gg/rove-corpus-fake")
toclipboard("user " .. lp.UserId)
local back = getclipboard and getclipboard() or ""
print("clipboard", #back)
