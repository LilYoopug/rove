-- Rove env log: anti-kick.lua, sandbox, offline sandbox, network off (answered 200), 2026-12-29 05:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script anti-kick.lua: 2.0 KB, sha256 ab12cd34ef56. 6 events, 1 threads, 3.2 s, ended: script finished.
-- Flags: !! hook x3 (Hooks functions), !! tamper x2 (Changes game code)
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.

getrawmetatable(game) -- L1 !! metatable; --> table (0 entries)
hookmetamethod(game, "__namecall", function(self) --[[ script function, line 3 ]] end) -- L3 !! hook, !! tamper; installs hook #52 (line 3) on game.__namecall; --> C function __namecall
local Kick = game:GetService("Players").LocalPlayer.Kick -- L10
replaceclosure(Kick, function() --[[ script function noKick, line 10 ]] end) -- L10 !! hook, !! tamper; installs hook #54 (line 10) on Player.Kick; --> C function Kick
game:GetService("ReplicatedStorage"):WaitForChild("AntiCheat", 10):FireServer("ok") -- L14 remote; RemoteEvent; through your __namecall hook
-- L14 !! hook; your hook #52 (FireServer) ran 120 times from game code, 1 from this script, 118 passed through

-- ===== summary =====
-- Your hook #52 (__namecall) ran 420 times from game code, 1 from this script, 400 passed through
-- End of log: script finished after 3.2 s.
