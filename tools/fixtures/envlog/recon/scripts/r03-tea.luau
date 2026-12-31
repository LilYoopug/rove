-- envrecon r03: TEA (32 rounds, delta 0x9E3779B9), 64-bit blocks as two 32-bit words, 128-bit key
local key = {0x01234567, 0x89ABCDEF, 0xFEDCBA98, 0x76543210}

local function tea_encrypt(v0, v1, k)
	local sum = 0
	for i = 1, 32 do
		sum = (sum + 0x9E3779B9) % 4294967296
		v0 = (v0 + bit32.bxor(bit32.lshift(v1, 4) + k[1], v1 + sum, bit32.rshift(v1, 5) + k[2])) % 4294967296
		v1 = (v1 + bit32.bxor(bit32.lshift(v0, 4) + k[3], v0 + sum, bit32.rshift(v0, 5) + k[4])) % 4294967296
	end
	return v0, v1
end

local function word(s, i)
	local a, b, c, d = string.byte(s, i, i + 3)
	return ((a * 256 + b) * 256 + c) * 256 + d
end

local function encrypt(msg)
	while #msg % 8 ~= 0 do msg = msg .. "\0" end
	local out = {}
	for i = 1, #msg, 8 do
		local a, b = tea_encrypt(word(msg, i), word(msg, i + 4), key)
		out[#out + 1] = string.format("%08X%08X", a, b)
	end
	return table.concat(out)
end

print("RECON_R03", encrypt("attack at dawn!"))
