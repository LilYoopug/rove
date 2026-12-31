-- envrecon r14 (review, unseen by the lifter's author): monoalphabetic substitution over bytes, the table shuffled (Fisher-Yates with math.random)
local perm = {}
for i = 0, 255 do perm[i] = i end
for i = 255, 1, -1 do
	local j = math.random(0, i)
	perm[i], perm[j] = perm[j], perm[i]
end

local function substitute(s)
	local out = {}
	for i = 1, #s do out[i] = string.char(perm[string.byte(s, i)]) end
	return table.concat(out)
end

local ct = substitute("meet me at noon")
print("U4", (ct:gsub(".", function(ch) return string.format("%02x", ch:byte()) end)))
