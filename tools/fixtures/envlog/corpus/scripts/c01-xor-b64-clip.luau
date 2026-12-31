-- Owner's case: plaintext -> repeating-key XOR -> base64 -> setclipboard
local HttpService = game:GetService("HttpService")
local Players = game:GetService("Players")

local function collect()
	local lp = Players.LocalPlayer
	local info = {
		user = lp and lp.Name or "unknown",
		uid = lp and lp.UserId or 0,
		hwid = "HWID-7F3A-91C2-55DE",
		place = game.PlaceId,
	}
	return HttpService:JSONEncode(info)
end

local function xorCrypt(data, key)
	local out = table.create(#data)
	for i = 1, #data do
		local k = string.byte(key, (i - 1) % #key + 1)
		out[i] = string.char(bit32.bxor(string.byte(data, i), k))
	end
	return table.concat(out)
end

local B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
local function b64encode(data)
	local out = {}
	for i = 1, #data, 3 do
		local a, b, c = string.byte(data, i, i + 2)
		local n = bit32.lshift(a, 16) + bit32.lshift(b or 0, 8) + (c or 0)
		local c1 = bit32.band(bit32.rshift(n, 18), 63)
		local c2 = bit32.band(bit32.rshift(n, 12), 63)
		local c3 = bit32.band(bit32.rshift(n, 6), 63)
		local c4 = bit32.band(n, 63)
		out[#out + 1] = B64:sub(c1 + 1, c1 + 1) .. B64:sub(c2 + 1, c2 + 1)
			.. (b and B64:sub(c3 + 1, c3 + 1) or "=") .. (c and B64:sub(c4 + 1, c4 + 1) or "=")
	end
	return table.concat(out)
end

local KEY = "s3cr3tK3y!"
local plain = collect()
print("plaintext", plain)
local enc = xorCrypt(plain, KEY)
local b64 = b64encode(enc)
print("CRYPTO_C01", b64)
setclipboard(b64)
-- round trip check
print("CRYPTO_C01_RT", xorCrypt(enc, KEY) == plain)
