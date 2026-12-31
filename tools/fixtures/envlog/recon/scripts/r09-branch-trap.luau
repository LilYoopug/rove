-- envrecon r09 (negative): a data-dependent branch whose second path never runs on the recorded input
-- (all lowercase). A reconstruction of only the taken path reproduces the output but is not the algorithm:
-- it must not be labelled verified.
local function enc(s, key)
	local out = {}
	for i = 1, #s do
		local b = string.byte(s, i)
		if b >= 0x60 then b = (b * 3 + key) % 256 else b = bit32.bxor(b, key) end
		out[i] = string.char(b)
	end
	return table.concat(out)
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
print("RECON_R09", hex(enc("abcdef", 77)))
