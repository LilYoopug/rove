-- Hostile: deep recursion to a stack overflow (caught), deeply nested tables and deep call chains
-- that make logged calls at depth.
local function rec(n) return rec(n + 1) + 1 end
print(pcall(rec, 1))
local function chain(n)
	if n == 0 then return game:GetService("Players").LocalPlayer.Name end
	return chain(n - 1)
end
print(chain(150))
local nested = {}
local cur = nested
for i = 1, 5000 do cur[1] = {i}; cur = cur[1] end
getgenv().Nested = nested
local be = Instance.new("BindableEvent")
print(pcall(be.Fire, be, nested)) -- Rove refuses very deep tables ("tables cannot be cyclic")
local function co_rec(n)
	if n == 0 then return writefile("deep.txt", "bottom") end
	return coroutine.wrap(co_rec)(n - 1)
end
print(pcall(co_rec, 150))
