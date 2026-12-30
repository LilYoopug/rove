-- Errors raised in functions a pcall'd function called, or in a metamethod it
-- set off, stay inside the pcall in the log: replaying the log goes on past them.
local function inner()
	local p = Instance.new("Part")
	p.Name = "inner"
	error("deep")
end
local function mid() inner() end
print("mid", pcall(mid))
local trap = setmetatable({}, { __index = function(_, k) error("meta " .. tostring(k)) end })
print("meta", pcall(function() return trap.x end))
print("nested", pcall(function()
	local okInner, e = pcall(mid)
	error("outer after " .. tostring(okInner))
end))
print("xpcall", xpcall(mid, function(m) return "handled: " .. tostring(m) end))
print("end")
