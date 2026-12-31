-- base64 with a custom (shuffled) alphabet, encode + decode
local ALPHA = "zyxwvutsrqponmlkjihgfedcbaZYXWVUTSRQPONMLKJIHGFEDCBA9876543210-_"
local function enc(data)
	local bits = data:gsub(".", function(c)
		local r, b = "", string.byte(c)
		for i = 8, 1, -1 do r = r .. (b % 2 ^ i - b % 2 ^ (i - 1) > 0 and "1" or "0") end
		return r
	end) .. "0000"
	local out = bits:gsub("%d%d%d?%d?%d?%d?", function(x)
		if #x < 6 then return "" end
		local c = 0
		for i = 1, 6 do c = c + (x:sub(i, i) == "1" and 2 ^ (6 - i) or 0) end
		return ALPHA:sub(c + 1, c + 1)
	end)
	return out .. ({"", "==", "="})[#data % 3 + 1]
end
local function dec(data)
	data = data:gsub("[^" .. ALPHA:gsub("%-", "%%-") .. "=]", "")
	return (data:gsub(".", function(x)
		if x == "=" then return "" end
		local r, f = "", (ALPHA:find(x, 1, true) - 1)
		for i = 6, 1, -1 do r = r .. (f % 2 ^ i - f % 2 ^ (i - 1) > 0 and "1" or "0") end
		return r
	end):gsub("%d%d%d?%d?%d?%d?%d?%d?", function(x)
		if #x ~= 8 then return "" end
		local c = 0
		for i = 1, 8 do c = c + (x:sub(i, i) == "1" and 2 ^ (8 - i) or 0) end
		return string.char(c)
	end))
end
local e = enc("Hello, Rove! user=alt01")
print("CRYPTO_C08", e)
print("CRYPTO_C08_RT", dec(e))
setclipboard(e)
