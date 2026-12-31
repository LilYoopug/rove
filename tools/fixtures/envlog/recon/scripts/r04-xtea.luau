-- envrecon r04: XTEA (32 cycles, key words picked by sum: k[(sum & 3) + 1], k[((sum >> 11) & 3) + 1])
local K = {0xDEADBEEF, 0x01234567, 0x0BADF00D, 0xCAFEBABE}

local function xtea(v0, v1)
	local sum, delta = 0, 0x9E3779B9
	for i = 1, 32 do
		v0 = (v0 + bit32.bxor(bit32.bxor(bit32.lshift(v1, 4), bit32.rshift(v1, 5)) + v1, sum + K[bit32.band(sum, 3) + 1])) % 4294967296
		sum = (sum + delta) % 4294967296
		v1 = (v1 + bit32.bxor(bit32.bxor(bit32.lshift(v0, 4), bit32.rshift(v0, 5)) + v0, sum + K[bit32.band(bit32.rshift(sum, 11), 3) + 1])) % 4294967296
	end
	return v0, v1
end

local a, b = xtea(0x41424344, 0x45464748)
print("RECON_R04", string.format("%08x %08x", a, b))
local c, d = xtea(1, 2)
print("RECON_R04_B", string.format("%08x %08x", c, d))
