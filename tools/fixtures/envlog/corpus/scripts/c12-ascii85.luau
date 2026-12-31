-- unseen test u3: Ascii85 / base85 encoding with arithmetic only (no bit32)
local function enc85(data)
	local parts = {}
	local pad = (4 - #data % 4) % 4
	data = data .. string.rep("\0", pad)
	for i = 1, #data, 4 do
		local b1, b2, b3, b4 = string.byte(data, i, i + 3)
		local n = ((b1 * 256 + b2) * 256 + b3) * 256 + b4
		if n == 0 then
			parts[#parts + 1] = "z"
		else
			local digits = table.create(5)
			for j = 5, 1, -1 do
				digits[j] = string.char(n % 85 + 33)
				n = n // 85
			end
			parts[#parts + 1] = table.concat(digits)
		end
	end
	local s = table.concat(parts)
	if pad > 0 then s = string.sub(s, 1, #s - pad) end
	return "<~" .. s .. "~>"
end

local secret = "Rove says: the vault pin is 4421"
local out = enc85(secret)
print("CRYPTO U3", out)
writefile("note85.txt", out)
