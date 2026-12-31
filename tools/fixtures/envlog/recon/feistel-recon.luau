-- ===== reconstructed algorithm 1 of 1: encrypt =====
-- structure: Feistel network, 12 rounds, 8-bit halves (left, right), round function mix(right, round), key schedule keys[(round - 1) % 3 + 1]
-- verified: reproduces "{\x1E" from encrypt(104, 105) (1 recorded call) and all 12 recorded mix calls; agrees with the script's own encrypt on 32 random inputs
-- rebuilt from 151 recorded operations (VM dataflow, not the source text)
do
	local keys = {23258, 33697, 31087} -- the script's table (upvalue of mix): math.random(0, 65535) at L2, L3, L4

	-- mix (defined L7): 12 calls, 12 verified; (105, 1) --> 191, (215, 2) --> 10, ...
	local function mix(value, round)
		local k = keys[(round - 1) % #keys + 1]
		local x = (value * 197 + k + round * 313) % 65536
		x = bit32.bxor(x, bit32.rshift(x, 5))
		x = bit32.bxor(x, bit32.lshift(x, 3))
		return x % 256
	end

	-- encrypt (defined L17): 1 call, 1 verified
	local function encrypt(left, right)
		for round = 1, 12 do
			left, right = right, bit32.bxor(left, mix(right, round))
		end
		return string.char(left, right)
	end

	-- inverse (derived from the Feistel structure; checked: decrypt(encrypt(x)) == x on 32 random inputs)
	local function decrypt(s)
		local left, right = string.byte(s, 1, 2)
		for round = 12, 1, -1 do
			left, right = bit32.bxor(right, mix(left, round)), left
		end
		return left, right
	end

	-- the recorded calls, replayed (output encoding seen after it: hex, string.format("%02X") at L30)
	local ct = encrypt(104, 105)
	assert(ct == "{\30", "reconstruction differs from the recorded output")
	print("RECON_MOCK encrypt(104, 105) =", (ct:gsub(".", function(c) return string.format("%02X", c:byte()) end)), "decrypt ->", decrypt(ct))
end
