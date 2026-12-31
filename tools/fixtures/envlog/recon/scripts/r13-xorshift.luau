-- envrecon r13 (review, unseen by the lifter's author): xorshift32 keystream (13, 17, 5), byte = state & 0xff, XOR with the data
local function xorshift_crypt(data, seed)
	local s = seed
	local out = {}
	for i = 1, #data do
		s = bit32.bxor(s, bit32.lshift(s, 13))
		s = bit32.bxor(s, bit32.rshift(s, 17))
		s = bit32.bxor(s, bit32.lshift(s, 5))
		out[i] = string.char(bit32.bxor(string.byte(data, i), bit32.band(s, 0xFF)))
	end
	return table.concat(out)
end

local c = xorshift_crypt("gems=500;vip=true", 2463534242)
print("U3", (c:gsub(".", function(ch) return string.format("%02x", ch:byte()) end)))
print("U3_RT", xorshift_crypt(c, 2463534242))
