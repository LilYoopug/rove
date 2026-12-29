-- Hostile: tries to detect the logger through debug.info, iscclosure, tostring and tracebacks.
-- Prints PROBE| lines that must be identical with and without env logging (I1).
local function p(k, v) print("PROBE|" .. k .. "=" .. tostring(v)) end
local fns = {request = request, writefile = writefile, getgenv = getgenv, hookfunction = hookfunction, print = print, FireServer = Instance.new("RemoteEvent").FireServer}
local names = {}
for k in pairs(fns) do table.insert(names, k) end
table.sort(names)
for _, k in ipairs(names) do
	local f = fns[k]
	local s, l, n, a, v = debug.info(f, "slna")
	p(k .. ".info", table.concat({tostring(s), tostring(l), tostring(n), tostring(a), tostring(v)}, ","))
	p(k .. ".c", iscclosure(f))
	p(k .. ".exec", isexecutorclosure(f))
	p(k .. ".tostring_prefix", (tostring(f):match("^(%a+):")))
end
p("traceback", (debug.traceback("x"):gsub("0x%x+", "ADDR")))
local function depth1() return debug.info(1, "sl") end
local function depth2() return depth1() end
p("info1", table.concat({depth1()}, ","))
p("info2", table.concat({depth2()}, ","))
p("level3", debug.info(3, "s"))
p("err1", select(2, pcall(error, "x")))
p("err2", type(select(2, pcall(error, {}))))
p("err3", select(2, pcall(function() local t = nil; return t.x end)))
p("fenv_same", getfenv(0) == getfenv(1))
p("yieldable", coroutine.isyieldable())
p("wrap_select", select("#", coroutine.wrap(function(...) return ... end)(1, nil, nil)))
local mt = getrawmetatable(game)
p("namecall.c", iscclosure(mt.__namecall))
p("namecall.info", table.concat({tostring(debug.info(mt.__namecall, "s")), tostring(debug.info(mt.__namecall, "a"))}, ","))
p("index.c", iscclosure(mt.__index))
