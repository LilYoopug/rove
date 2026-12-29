-- Surface (crypt and encoding): hashes, base64, lz4, json. No flags by themselves.
local s = "rove corpus data"
local e = crypt.base64encode(s)
print(e, crypt.base64decode(e) == s)
print(pcall(crypt.hash, s, "sha256"))
local key = crypt.generatekey and crypt.generatekey()
if key and crypt.encrypt then
	local ok, enc, iv = pcall(crypt.encrypt, s, key)
	if ok then print(pcall(crypt.decrypt, enc, key, iv)) end
end
if lz4compress then
	local c = lz4compress(string.rep(s, 10))
	print(#c, lz4decompress(c, #s * 10) == string.rep(s, 10))
end
print(base64_encode and base64_encode("x"), base64 and base64.encode("y"))
local json = game:GetService("HttpService"):JSONEncode({list = {1, 2, 3}, map = {a = true}})
print(json)
