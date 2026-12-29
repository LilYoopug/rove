-- Surface (memory scans): getgc/filtergc/getreg/getinstances/getnilinstances/getscripts/getloadedmodules/getsenv.
local fns, tables = 0, 0
for _, v in ipairs(getgc(true)) do
	if type(v) == "function" then fns += 1 elseif type(v) == "table" then tables += 1 end
end
local reg = getreg()
local inst = getinstances()
local nils = getnilinstances()
local scripts = getscripts()
local mods = getloadedmodules()
local running = getrunningscripts and getrunningscripts() or {}
local found = filtergc and filtergc("table", {Keys = {"Coins"}}, true)
for _, s in ipairs(scripts) do
	if s:IsA("LocalScript") then
		local ok, env = pcall(getsenv, s)
		if ok and env then print("senv of", s:GetFullName()) break end
	end
end
print("scan", fns, tables, #reg, #inst, #nils, #scripts, #mods, #running, found ~= nil)
