-- SHA-256 + HMAC-SHA256. sha256("abc") = ba7816bf...; HMAC(key "key", fox) = f7bc83f4...
local band, bor, bxor, bnot, rrotate, rshift = bit32.band, bit32.bor, bit32.bxor, bit32.bnot, bit32.rrotate, bit32.rshift
local K = {
	0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
	0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
	0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
	0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
	0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
	0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
	0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
	0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
}
local function preprocess(msg)
	local len = #msg
	msg = msg .. "\128" .. string.rep("\0", (55 - len) % 64)
	local bits = len * 8
	local tail = ""
	for i = 7, 0, -1 do tail = tail .. string.char(math.floor(bits / 2 ^ (i * 8)) % 256) end
	return msg .. tail
end
local function sha256(msg)
	msg = preprocess(msg)
	local H = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19}
	for chunk = 1, #msg, 64 do
		local w = {}
		for i = 0, 15 do
			local a, b, c, d = string.byte(msg, chunk + i * 4, chunk + i * 4 + 3)
			w[i] = bor(bit32.lshift(a, 24), bit32.lshift(b, 16), bit32.lshift(c, 8), d)
		end
		for i = 16, 63 do
			local s0 = bxor(rrotate(w[i - 15], 7), rrotate(w[i - 15], 18), rshift(w[i - 15], 3))
			local s1 = bxor(rrotate(w[i - 2], 17), rrotate(w[i - 2], 19), rshift(w[i - 2], 10))
			w[i] = band(w[i - 16] + s0 + w[i - 7] + s1, 0xffffffff)
		end
		local a, b, c, d, e, f, g, h = table.unpack(H)
		for i = 0, 63 do
			local S1 = bxor(rrotate(e, 6), rrotate(e, 11), rrotate(e, 25))
			local ch = bxor(band(e, f), band(bnot(e), g))
			local t1 = band(h + S1 + ch + K[i + 1] + w[i], 0xffffffff)
			local S0 = bxor(rrotate(a, 2), rrotate(a, 13), rrotate(a, 22))
			local maj = bxor(band(a, b), band(a, c), band(b, c))
			local t2 = band(S0 + maj, 0xffffffff)
			h, g, f, e, d, c, b, a = g, f, e, band(d + t1, 0xffffffff), c, b, a, band(t1 + t2, 0xffffffff)
		end
		H[1] = band(H[1] + a, 0xffffffff); H[2] = band(H[2] + b, 0xffffffff)
		H[3] = band(H[3] + c, 0xffffffff); H[4] = band(H[4] + d, 0xffffffff)
		H[5] = band(H[5] + e, 0xffffffff); H[6] = band(H[6] + f, 0xffffffff)
		H[7] = band(H[7] + g, 0xffffffff); H[8] = band(H[8] + h, 0xffffffff)
	end
	local out = {}
	for i = 1, 8 do out[i] = string.char(rshift(H[i], 24), band(rshift(H[i], 16), 255), band(rshift(H[i], 8), 255), band(H[i], 255)) end
	return table.concat(out)
end
local function hmac(key, msg)
	if #key > 64 then key = sha256(key) end
	key = key .. string.rep("\0", 64 - #key)
	local ipad = key:gsub(".", function(c) return string.char(bxor(string.byte(c), 0x36)) end)
	local opad = key:gsub(".", function(c) return string.char(bxor(string.byte(c), 0x5c)) end)
	return sha256(opad .. sha256(ipad .. msg))
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
print("CRYPTO_C05_SHA", hex(sha256("abc")))
print("CRYPTO_C05_HMAC", hex(hmac("key", "The quick brown fox jumps over the lazy dog")))
local sig = hex(hmac("webhook-signing-secret-42", '{"user":"alt01","place":' .. game.PlaceId .. '}'))
request({Url = "https://example.invalid/hook", Method = "POST", Headers = {["X-Signature"] = sig}, Body = "{}"})
