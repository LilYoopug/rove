-- Realistic: CPU-heavy pure-Lua work (pathing grid, string building, sorting). Mostly quiet.
local grid = {}
for x = 1, 200 do
	grid[x] = {}
	for y = 1, 200 do
		grid[x][y] = (x * 31 + y * 17) % 7 == 0
	end
end
local count = 0
for x = 1, 200 do for y = 1, 200 do if grid[x][y] then count += 1 end end end
local parts = {}
for i = 1, 20000 do parts[i] = tostring(i % 97) end
local s = table.concat(parts, ",")
local nums = {}
for i = 1, 50000 do nums[i] = (i * 2654435761) % 1000003 end
table.sort(nums)
local acc = 0
for i = 1, 1000000 do acc = (acc + i * i) % 1000000007 end
print("heavy", count, #s, nums[1], acc)
