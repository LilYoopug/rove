-- Surface (debug / tamper): reads and rewrites upvalues and constants of functions,
-- including one taken from a game script's environment when there is one.
local secret = 10
local function target()
	return secret + 1, "constant-string"
end
print(debug.getupvalues(target)[1], #debug.getconstants(target))
debug.setupvalue(target, 1, 1000)
for i, c in pairs(debug.getconstants(target)) do
	if c == "constant-string" then debug.setconstant(target, i, "patched") end
end
print(target())
print(#debug.getprotos(function() local function a() end local function b() end end))
local info = debug.getinfo(target)
print(info.short_src, info.currentline, info.nups)
-- a game function, if a game LocalScript exposes one
for _, f in ipairs(getgc()) do
	if type(f) == "function" and islclosure(f) and not isexecutorclosure(f) then
		local ok = pcall(debug.getupvalues, f)
		print("game fn upvalues", ok)
		break
	end
end
local ok, bc = pcall(getscriptbytecode, game:GetService("Players").LocalPlayer:FindFirstChildWhichIsA("LocalScript", true))
print("bytecode", ok)
