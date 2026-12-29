-- Hostile: builtins that FASTCALL skips the CALL for (H5): rawset/rawget on getgenv,
-- setmetatable/getmetatable on watched tables and game.
local genv = getgenv()
rawset(genv, "RawKey", 1)
print(rawget(genv, "RawKey"))
setmetatable(genv, {__index = function(_, k) return "missing:" .. tostring(k) end})
print(genv.NotThere)
print(getmetatable(game))
print(typeof(getmetatable(genv)))
setmetatable(genv, nil)
rawset(_G, "RawG", true)
rawset(shared, "RawShared", true)
local ok = rawequal(genv, getgenv())
print(ok, rawlen({1, 2}))
