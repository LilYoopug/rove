-- Realistic: a "load once" guard on getgenv and shared state through _G/shared.
if getgenv().CorpusLoaded then
	warn("already loaded")
	return
end
getgenv().CorpusLoaded = true
getgenv().Settings = {AutoFarm = true, Delay = 0.1, Target = "Passive_00002"}
_G.CorpusVersion = "1.2.3"
shared.CorpusShared = {count = 0}
shared.CorpusShared.count += 1
for k, v in pairs(getgenv().Settings) do print(k, v) end
print(getgenv().CorpusLoaded, _G.CorpusVersion, shared.CorpusShared.count)
