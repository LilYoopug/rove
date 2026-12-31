-- envrecon r06: LCG keystream XOR (MSVC constants, mod 2^31), seeded per message
local function lcg_crypt(data, seed)
	local state = seed
	local out = {}
	for i = 1, #data do
		state = (state * 214013 + 2531011) % 2147483648
		local k = bit32.rshift(state, 16) % 256
		out[i] = string.char(bit32.bxor(string.byte(data, i), k))
	end
	return table.concat(out)
end

local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
local c = lcg_crypt("coins=999;admin=false", 1337)
print("RECON_R06", hex(c))
print("RECON_R06_RT", lcg_crypt(c, 1337))
