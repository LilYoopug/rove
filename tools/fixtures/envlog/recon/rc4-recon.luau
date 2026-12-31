-- ===== reconstructed algorithm 1 of 1: rc4 =====
-- algorithm: RC4 (KSA over a 256-entry state table, then PRGA keystream XOR); a stream cipher: output byte n = data byte n XOR keystream byte n
-- verified: reproduces both recorded calls (rc4("Key", "Plaintext") --> "\xBB\xF3...", rc4("R0veSecretKey", "token=abc123;session=xyz") --> "\xF00\xF4...");
--   agrees with the script's own rc4 on 32 random (key, data) pairs, data lengths 0-64
-- rebuilt from 4,123 recorded operations (VM dataflow, not the source text)
do
	-- rc4 (defined L2): 2 calls, 2 verified
	local function rc4(key, data)
		local S = {} -- made inside rc4, 256 entries
		for i = 0, 255 do
			S[i] = i
		end
		local j = 0
		for i = 0, 255 do -- KSA
			j = (j + S[i] + string.byte(key, i % #key + 1)) % 256
			S[i], S[j] = S[j], S[i]
		end
		local i = 0
		j = 0
		local out = {}
		for n = 1, #data do -- PRGA: trip count = #data (9 and 24 in the recorded calls)
			i = (i + 1) % 256
			j = (j + S[i]) % 256
			S[i], S[j] = S[j], S[i]
			out[n] = string.char(bit32.bxor(string.byte(data, n), S[(S[i] + S[j]) % 256]))
		end
		return table.concat(out)
	end

	-- the recorded calls, replayed
	assert(rc4("Key", "Plaintext") == "\xBB\xF3\x16\xE8\xD9\x40\xAF\x0A\xD3", "reconstruction differs from recorded call 1")
	assert(rc4("R0veSecretKey", "token=abc123;session=xyz") == "\xF0\x30\xF4\x75\xD9\xDD\x2D\x6D\xA4\xD5\xE2\x52\x01\x35\xAE\xA0\xDA\x15\x48\x47\x32\xFC\x6F\xA7", "reconstruction differs from recorded call 2")
	print("RECON_MOCK rc4 replay ok")
end
