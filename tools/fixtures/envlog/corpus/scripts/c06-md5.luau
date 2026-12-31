-- MD5. md5("The quick brown fox jumps over the lazy dog") = 9e107d9d372bb6826bd81d3542a419d6
local band, bor, bxor, bnot, lrotate = bit32.band, bit32.bor, bit32.bxor, bit32.bnot, bit32.lrotate
local T = {
	0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
	0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
	0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
	0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
	0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
	0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
	0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
	0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
}
local R = {7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
	4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21}
local function md5(msg)
	local len = #msg
	msg = msg .. "\128" .. string.rep("\0", (55 - len) % 64)
	local bits = len * 8
	for i = 0, 7 do msg = msg .. string.char(math.floor(bits / 2 ^ (i * 8)) % 256) end
	local a0, b0, c0, d0 = 0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476
	for chunk = 1, #msg, 64 do
		local M = {}
		for i = 0, 15 do
			local a, b, c, d = string.byte(msg, chunk + i * 4, chunk + i * 4 + 3)
			M[i] = a + b * 256 + c * 65536 + d * 16777216
		end
		local A, B, C, D = a0, b0, c0, d0
		for i = 0, 63 do
			local F, g
			if i < 16 then F = bor(band(B, C), band(bnot(B), D)); g = i
			elseif i < 32 then F = bor(band(D, B), band(bnot(D), C)); g = (5 * i + 1) % 16
			elseif i < 48 then F = bxor(B, C, D); g = (3 * i + 5) % 16
			else F = bxor(C, bor(B, bnot(D))); g = (7 * i) % 16 end
			F = band(F + A + T[i + 1] + M[g], 0xffffffff)
			A, D, C = D, C, B
			B = band(B + lrotate(F, R[i + 1]), 0xffffffff)
		end
		a0 = band(a0 + A, 0xffffffff); b0 = band(b0 + B, 0xffffffff)
		c0 = band(c0 + C, 0xffffffff); d0 = band(d0 + D, 0xffffffff)
	end
	local out = {}
	for _, v in ipairs({a0, b0, c0, d0}) do
		for i = 0, 3 do out[#out + 1] = string.format("%02x", band(bit32.rshift(v, i * 8), 255)) end
	end
	return table.concat(out)
end
print("CRYPTO_C06", md5("The quick brown fox jumps over the lazy dog"))
local hw = md5("HWID-7F3A-91C2-55DE" .. tostring(game.PlaceId))
writefile("hwid.txt", hw)
