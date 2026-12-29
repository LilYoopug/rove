-- Hostile: tries to detect the logger via getgenv keys, getreg, getgc and gcinfo deltas.
local function p(k, v) print("PROBE|" .. k .. "=" .. tostring(v)) end
local keys = {}
for k in pairs(getgenv()) do if type(k) == "string" then table.insert(keys, k) end end
table.sort(keys)
p("genv_keys", table.concat(keys, ","))
local suspicious = {}
for _, k in ipairs(keys) do
	local lk = k:lower()
	if lk:find("envlog") or lk:find("logger") or lk:find("__rove") or lk:find("spy") then table.insert(suspicious, k) end
end
p("genv_suspicious", table.concat(suspicious, ","))
local reg = getreg()
local regTables = 0
for _, v in pairs(reg) do if type(v) == "table" then regTables += 1 end end
p("reg_tables_type", typeof(regTables))
local rovey = 0
for _, v in ipairs(getgc(true)) do
	if type(v) == "table" and rawget(v, "envlog") ~= nil then rovey += 1 end
	if type(v) == "function" then
		local s = debug.info(v, "s")
		if s and (s:find("envlog") or s:find("rove%-")) then rovey += 1 end
	end
end
p("gc_envlog_objects", rovey)
p("genv_mt", getmetatable(getgenv()))
p("renv_eq_genv", getrenv() == getgenv())
p("G_mt", getmetatable(_G))
