-- CRC32 (reflected, poly 0xEDB88320, table built at run time). fox -> 414fa339
local CRC = {}
for i = 0, 255 do
	local c = i
	for _ = 1, 8 do
		if bit32.band(c, 1) == 1 then c = bit32.bxor(bit32.rshift(c, 1), 0xEDB88320) else c = bit32.rshift(c, 1) end
	end
	CRC[i] = c
end
local function crc32(s)
	local c = 0xFFFFFFFF
	for i = 1, #s do
		c = bit32.bxor(CRC[bit32.band(bit32.bxor(c, string.byte(s, i)), 0xFF)], bit32.rshift(c, 8))
	end
	return bit32.bxor(c, 0xFFFFFFFF)
end
print("CRYPTO_C07", string.format("%08x", crc32("The quick brown fox jumps over the lazy dog")))
local payload = "integrity-check:" .. game.PlaceId
print("CRYPTO_C07_B", string.format("%08x", crc32(payload)))
