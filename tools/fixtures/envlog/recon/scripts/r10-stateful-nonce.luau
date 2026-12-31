-- envrecon r10: state across calls (a nonce upvalue bumped per message): the reconstruction must carry
-- the state and replay the calls in order
local nonce = 41
local function seal(msg)
	nonce = nonce + 1
	local out = {}
	for i = 1, #msg do
		out[i] = string.char(bit32.bxor(string.byte(msg, i), (nonce * 31 + i) % 256))
	end
	return string.char(nonce % 256) .. table.concat(out)
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end)) end
print("RECON_R10", hex(seal("hello")), hex(seal("hello")), hex(seal("world!")))
