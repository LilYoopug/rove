-- Surface (metatables and env): getrawmetatable(game), setreadonly, getrenv, getfenv/setfenv, setrawmetatable.
local mt = getrawmetatable(game)
print(isreadonly(mt))
setreadonly(mt, false)
local oldIndex = mt.__index
mt.__index = newcclosure(function(self, k)
	if k == "CorpusSecret" then return "spoofed" end
	return oldIndex(self, k)
end)
setreadonly(mt, true)
print(game.CorpusSecret)
local renv = getrenv()
print(typeof(renv.game), renv.print == print)
local env = getfenv(1)
env.InjectedGlobal = 5
print(InjectedGlobal)
local function f() return Hidden end
setfenv(f, setmetatable({Hidden = "from fenv"}, {__index = getfenv(0)}))
print(f())
local t = setrawmetatable({}, {__index = function() return 1 end})
print(t.anything)
