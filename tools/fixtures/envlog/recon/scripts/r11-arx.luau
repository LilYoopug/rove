-- envrecon r11 (review, unseen by the lifter's author): ARX block cipher (Speck-like 32/64 words, 20 rounds): rotate, add, xor; key schedule from 4 key words
local function ror(x, r) return bit32.rrotate(x, r) end
local function rol(x, r) return bit32.lrotate(x, r) end

local function schedule(k)
	local rk = {k[1]}
	local l = {k[2], k[3], k[4]}
	for i = 1, 19 do
		l[i + 3] = bit32.bxor((rk[i] + ror(l[i], 8)) % 4294967296, i - 1)
		rk[i + 1] = bit32.bxor(rol(rk[i], 3), l[i + 3])
	end
	return rk
end

local function arx_encrypt(x, y, rk)
	for i = 1, 20 do
		x = bit32.bxor((ror(x, 8) + y) % 4294967296, rk[i])
		y = bit32.bxor(rol(y, 3), x)
	end
	return x, y
end

local rk = schedule({0x03020100, 0x0b0a0908, 0x13121110, 0x1b1a1918})
local a, b = arx_encrypt(0x6c617669, 0x7565646c, rk)
print("U1", string.format("%08x %08x", a, b))
