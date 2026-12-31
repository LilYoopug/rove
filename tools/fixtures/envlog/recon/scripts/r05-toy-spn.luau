-- envrecon r05: toy SPN, 32-bit block as 4 bytes, 4 rounds: add round key, S-box (a 256-entry table), byte rotation + xor mixing
local SBOX = {}
for i = 0, 255 do SBOX[i] = (i * 167 + 59) % 256 end -- a bijection (167 is odd)

local function round_keys(key)
	local rk = {}
	for r = 1, 5 do
		rk[r] = {}
		for i = 1, 4 do rk[r][i] = string.byte(key, ((r + i - 2) % #key) + 1) end
	end
	return rk
end

local function spn_block(b, rk)
	local s = {b[1], b[2], b[3], b[4]}
	for r = 1, 4 do
		for i = 1, 4 do s[i] = SBOX[bit32.bxor(s[i], rk[r][i])] end
		s = {s[2], s[3], s[4], s[1]}
		for i = 1, 3 do s[i + 1] = bit32.bxor(s[i + 1], s[i]) end
	end
	for i = 1, 4 do s[i] = bit32.bxor(s[i], rk[5][i]) end
	return s
end

local function encrypt(msg, key)
	local rk = round_keys(key)
	local out = {}
	for i = 1, #msg, 4 do
		local s = spn_block({string.byte(msg .. "\0\0\0", i, i + 3)}, rk)
		out[#out + 1] = string.char(s[1], s[2], s[3], s[4])
	end
	return table.concat(out)
end

local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
print("RECON_R05", hex(encrypt("spn test", "k3y!")))
