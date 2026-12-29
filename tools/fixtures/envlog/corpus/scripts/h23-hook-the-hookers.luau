-- Hostile: hooks the executor functions a logger would rely on (hookfunction, getgenv, request,
-- task.spawn, loadstring) and keeps using them through the hooks.
local oldSpawn
oldSpawn = hookfunction(task.spawn, function(f, ...) return oldSpawn(f, ...) end)
local oldLoad
oldLoad = hookfunction(loadstring, function(src, name) return oldLoad(src, name) end)
local oldGenv
oldGenv = hookfunction(getgenv, function() return oldGenv() end)
local oldHook
oldHook = hookfunction(hookfunction, function(a, b) return oldHook(a, b) end)
local oldReq
oldReq = hookfunction(request, newcclosure(function(o) o.Url = o.Url .. "&hooked=1" return oldReq(o) end))
task.spawn(function() getgenv().ViaHookedSpawn = true end)
loadstring("getgenv().ViaHookedLoad = true")()
request({Url = "https://example.com/?x=1"})
local oldIndex
oldIndex = hookmetamethod(game, "__index", function(self, k)
	if k == "CorpusFake" then return 123 end
	return oldIndex(self, k)
end)
print(game.CorpusFake, game.PlaceId)
