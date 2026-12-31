-- envrecon r12 (review, unseen by the lifter's author): Feistel variant, 16 rounds, 16-bit halves, round function with a 4-word key schedule picked by (round * 3) % 4
local K = {0x1F2E, 0x3D4C, 0x5B6A, 0x7988}

local function F(r, round)
	local k = K[(round * 3) % 4 + 1]
	local t = bit32.band(r * 31 + k, 0xFFFF)
	t = bit32.bxor(t, bit32.rshift(t, 7))
	return bit32.band(bit32.bxor(t, bit32.lshift(t, 2)), 0xFFFF)
end

local function feistel16(L, R)
	for round = 0, 15 do
		L, R = R, bit32.bxor(L, F(R, round))
	end
	return L, R
end

local function seal(s)
	local out = {}
	for i = 1, #s, 4 do
		local a, b, c, d = string.byte(s .. "\0\0\0", i, i + 3)
		local L, R = feistel16(a * 256 + b, c * 256 + d)
		out[#out + 1] = string.format("%04x%04x", L, R)
	end
	return table.concat(out)
end

print("U2", seal("feistel!"))
