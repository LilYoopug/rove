-- Review of the owner's env test fixes (31 Dec): shapes the first fix did
-- not cover. Replaying the .lua (guard line deleted) must print the same.
print("S69 start")

-- 1. A metamethod run 100 times with different keys, and 30 writes.
local hits = 0
local p = setmetatable({}, {__index = function(self, key)
	hits = hits + 1
	print("idx", key)
	return #key
end, __newindex = function(self, k, v)
	print("set", k, v)
	rawset(self, k, v)
end})
for i = 1, 100 do
	local v = p["key" .. i]
end
for i = 1, 30 do p["n" .. i] = i end
print("hits", hits)

-- 2. getfenv(2) from inside a function, setfenv on a function the script calls itself.
local function f()
	local e = getfenv(2)
	e.FROM_F = 1
	return e
end
local e = f()
print("fenv", e.FROM_F)
local sandbox = setmetatable({}, {__index = getfenv()})
local function g() print("in g", type(game)) end
setfenv(g, sandbox)
g()

-- 3. A table filled by rawset in a loop, then handed on.
local store = {}
for i = 1, 12 do rawset(store, i, i) end
print("store", rawget(store, 12))

-- 4. A newcclosure called twice with different arguments.
local w = newcclosure(function(a) print("ncc", a) end)
w(1)
w(2)

-- 5. An __index table chain and a table that holds itself.
local base = {Greeting = "hi"}
local obj = setmetatable({}, {__index = setmetatable({Mid = true}, {__index = base})})
print("chain", obj.Greeting, obj.Mid)
local t = {name = "self"}
t.me = t
print("self", rawget(t, "me") == t)
print("S69 end")
