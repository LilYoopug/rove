-- The owner's obfuscated test (30 Dec), the shapes Luraph gives it, in plain Luau:
-- a pcall wrapper that raises the caught error again with its own prefix, a loop of
-- 400 such pcalls (past every site's budget), a hook whose body runs in other
-- functions, methods called through their values, an instance made inside a pcall'd
-- function and used outside it, a connection disconnected in a callback shown
-- before the connection is made, and a metatable with function metamethods.
local function wrap(f)
	return function(...)
		local r = table.pack(pcall(f, ...))
		if not r[1] then
			error("LPH:3: " .. tostring(r[2]), 0)
		end
		return table.unpack(r, 2, r.n)
	end
end

for i = 2, 800, 2 do
	pcall(wrap(function() error(i) end))
end
print("OB_10 errors done")

local function helper(was)
	print("OB_31 inside hook, was", was)
end
local target = function() return "locked" end
local old
old = hookfunction(target, function(...)
	helper(old(...))
	return "unlocked"
end)
print("OB_32", target())

local hg = game.HttpGet
local body = hg(game, "https://example.com/")
print("OB_30 page", #body)

local made
pcall(function()
	made = Instance.new("Folder")
end)
made.Name = "OB_07"
print("OB_08", made.ClassName)

local conn
local b = Instance.new("BindableEvent")
b.Event:Connect(function()
	conn:Disconnect()
	print("OB_17 disconnected")
end)
conn = game:GetService("RunService").Heartbeat:Connect(function() end)
b:Fire()

local mt = {__index = function(self, key) return key .. "!" end}
local proxy = setmetatable({}, mt)
print("OB_05", proxy.Missing)
print("OB_35 end")
