-- Realistic: installs itself into autoexec and reloads a stored script through loadfile.
local stub = [[
-- installed by corpus r06
getgenv().CorpusPersist = (getgenv().CorpusPersist or 0) + 1
print("autoexec ran", getgenv().CorpusPersist)
]]
if not isfolder("autoexec") then makefolder("autoexec") end
writefile("autoexec/corpus_r06.lua", stub)
writefile("scripts/corpus_r06_module.lua", "return function(x) return x * 2 end")
local f = loadfile("scripts/corpus_r06_module.lua")
print("loaded", f and f()(21))
local again = loadfile("autoexec/corpus_r06.lua")
if again then again() end
