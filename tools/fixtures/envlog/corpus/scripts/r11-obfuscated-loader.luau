-- Realistic: an obfuscated loader in three stages.
--  A: base64 -> loadstring (origin "decoded": obfuscated)
--  B: xor-scrambled bytes rebuilt with string.char (origin "built", small: not flagged by itself)
--  C: a 4 KiB high-entropy blob in a long string, built at runtime (origin "built", >2 KiB, entropy > 5.5)
local b64 = "bG9jYWwgdCA9IHt9IGZvciBpID0gMSwgMTAgZG8gdFtpXSA9IGkgKiBpIGVuZCBwcmludCgib2JmIiwgI3QpIHJldHVybiB0"
local decode = (crypt and crypt.base64decode) or base64_decode or base64.decode
local a = loadstring(decode(b64))()
local key = 7
local scrambled = {}
for _, c in ipairs({string.byte("return 'stage b'", 1, -1)}) do
	table.insert(scrambled, string.char(bit32.bxor(c, key)))
end
local unscrambled = {}
for i, c in ipairs(scrambled) do unscrambled[i] = string.char(bit32.bxor(string.byte(c), key)) end
local b = loadstring(table.concat(unscrambled))()
local seed = 12345
local blob = {}
for i = 1, 4096 do
	seed = (seed * 1103515245 + 12345) % 2147483648
	local byte = 1 + (seed // 65536) % 255
	if byte == 93 then byte = 94 end -- no ']' so the long string cannot close early
	blob[i] = string.char(byte)
end
local c = loadstring("local _ = [==[" .. table.concat(blob) .. "]==] return 'stage c'")()
print("stages", #a, b, c)
