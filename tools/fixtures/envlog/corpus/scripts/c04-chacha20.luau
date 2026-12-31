-- ChaCha20 (RFC 8439 2.4.2): key 00..1f, nonce 000000000000004a00000000, counter 1
local band, bxor, lrotate = bit32.band, bit32.bxor, bit32.lrotate
local function qr(x, a, b, c, d)
	x[a] = band(x[a] + x[b], 0xffffffff); x[d] = lrotate(bxor(x[d], x[a]), 16)
	x[c] = band(x[c] + x[d], 0xffffffff); x[b] = lrotate(bxor(x[b], x[c]), 12)
	x[a] = band(x[a] + x[b], 0xffffffff); x[d] = lrotate(bxor(x[d], x[a]), 8)
	x[c] = band(x[c] + x[d], 0xffffffff); x[b] = lrotate(bxor(x[b], x[c]), 7)
end
local function le32(s, i)
	local a, b, c, d = string.byte(s, i, i + 3)
	return a + b * 256 + c * 65536 + d * 16777216
end
local function block(key, counter, nonce)
	local st = {0x61707865, 0x3320646e, 0x79622d32, 0x6b206574}
	for i = 0, 7 do st[5 + i] = le32(key, i * 4 + 1) end
	st[13] = counter
	for i = 0, 2 do st[14 + i] = le32(nonce, i * 4 + 1) end
	local x = table.clone(st)
	for _ = 1, 10 do
		qr(x, 1, 5, 9, 13); qr(x, 2, 6, 10, 14); qr(x, 3, 7, 11, 15); qr(x, 4, 8, 12, 16)
		qr(x, 1, 6, 11, 16); qr(x, 2, 7, 12, 13); qr(x, 3, 8, 9, 14); qr(x, 4, 5, 10, 15)
	end
	local out = {}
	for i = 1, 16 do
		local v = band(x[i] + st[i], 0xffffffff)
		out[#out + 1] = string.char(band(v, 255), band(bit32.rshift(v, 8), 255), band(bit32.rshift(v, 16), 255), bit32.rshift(v, 24))
	end
	return table.concat(out)
end
local function chacha20(key, counter, nonce, data)
	local out = {}
	for i = 1, #data, 64 do
		local ks = block(key, counter, nonce)
		counter = counter + 1
		for j = 0, math.min(63, #data - i) do
			out[#out + 1] = string.char(bxor(string.byte(data, i + j), string.byte(ks, j + 1)))
		end
	end
	return table.concat(out)
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
local key = ""
for i = 0, 31 do key = key .. string.char(i) end
local nonce = "\0\0\0\0\0\0\0\74\0\0\0\0"
local pt = "Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it."
local ct = chacha20(key, 1, nonce, pt)
print("CRYPTO_C04", hex(ct):sub(1, 64))
writefile("out.bin", ct)
