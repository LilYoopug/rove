-- XXTEA (corrected block TEA), delta 0x9E3779B9
local band, bxor, lshift, rshift = bit32.band, bit32.bxor, bit32.lshift, bit32.rshift
local DELTA = 0x9E3779B9
local function toWords(s)
	local v = {}
	for i = 1, #s, 4 do
		local a, b, c, d = string.byte(s, i, i + 3)
		v[#v + 1] = (a or 0) + (b or 0) * 256 + (c or 0) * 65536 + (d or 0) * 16777216
	end
	return v
end
local function fromWords(v)
	local o = {}
	for i = 1, #v do o[i] = string.char(band(v[i], 255), band(rshift(v[i], 8), 255), band(rshift(v[i], 16), 255), rshift(v[i], 24)) end
	return table.concat(o)
end
local function encrypt(v, k)
	local n = #v
	local rounds = 6 + 52 // n
	local sum, z = 0, v[n]
	for _ = 1, rounds do
		sum = band(sum + DELTA, 0xffffffff)
		local e = band(rshift(sum, 2), 3)
		for p = 1, n do
			local y = v[p % n + 1]
			local mx = bxor(rshift(z, 5), lshift(y, 2)) + bxor(rshift(y, 3), lshift(z, 4))
			mx = bxor(band(mx, 0xffffffff), bxor(sum, y) + bxor(k[band(bxor(p - 1, e), 3) + 1], z))
			v[p] = band(v[p] + mx, 0xffffffff)
			z = v[p]
		end
	end
	return v
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
local key = toWords("0123456789abcdef")
local ct = fromWords(encrypt(toWords("XXTEA test data!"), key))
print("CRYPTO_C09", hex(ct))
setclipboard(hex(ct))
