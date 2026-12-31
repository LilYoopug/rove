-- Loader: loadstring(game:HttpGet(url))() of an obfuscated UI library (IronBrew2-shaped VM, the
-- fake HTTP body: fixtures/obf_payload_ib2.lua). The payload chains one more stage from the same
-- loader the first time (it fetches itself again), then the script uses the library it returned.
local url = "https://raw.githubusercontent.com/rove-corpus/hub/main/loader.lua"
local Lib = loadstring(game:HttpGet(url))()
local win = Lib.new("ObfHub")
win:Tab("Main")
local ok = pcall(function()
	win:Tab(nil)
end)
print("LD_06 bad tab caught", ok)
print("LD_07 end", getgenv().LoaderStage2)
