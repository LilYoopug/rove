-- RC4 (KSA + PRGA). Vector: key "Key", "Plaintext" -> BBF316E8D940AF0AD3
local function rc4(key, data)
	local S = {}
	for i = 0, 255 do S[i] = i end
	local j = 0
	for i = 0, 255 do
		j = (j + S[i] + string.byte(key, i % #key + 1)) % 256
		S[i], S[j] = S[j], S[i]
	end
	local i = 0
	j = 0
	local out = {}
	for n = 1, #data do
		i = (i + 1) % 256
		j = (j + S[i]) % 256
		S[i], S[j] = S[j], S[i]
		local K = S[(S[i] + S[j]) % 256]
		out[n] = string.char(bit32.bxor(string.byte(data, n), K))
	end
	return table.concat(out)
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02X", string.byte(c)) end)) end
print("CRYPTO_C02", hex(rc4("Key", "Plaintext")))
local secret = rc4("R0veSecretKey", "token=abc123;session=xyz")
print("CRYPTO_C02_B", hex(secret))
setclipboard(hex(secret))
