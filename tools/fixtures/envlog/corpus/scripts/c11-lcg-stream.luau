-- unseen test u2: a home-made stream cipher: djb2 seed -> LCG (Numerical Recipes) keystream, byte add + rotate
local Cipher = {}
Cipher.__index = Cipher

function Cipher.new(pass)
	local h = 5381
	for i = 1, #pass do h = (h * 33 + string.byte(pass, i)) % 4294967296 end
	return setmetatable({ state = h }, Cipher)
end

function Cipher:nextByte()
	self.state = (self.state * 1664525 + 1013904223) % 4294967296
	return bit32.extract(self.state, 24, 8)
end

function Cipher:apply(data)
	local out = buffer.create(#data)
	for i = 0, #data - 1 do
		local p = string.byte(data, i + 1)
		local k = self:nextByte()
		local v = (p + k) % 256
		v = bit32.band(bit32.bor(bit32.lshift(v, 3), bit32.rshift(v, 5)), 0xFF)
		buffer.writeu8(out, i, v)
	end
	return buffer.tostring(out)
end

local function hex(s)
	return (string.gsub(s, ".", function(c) return string.format("%02x", string.byte(c)) end))
end

local c = Cipher.new("hunter2")
local sealed = c:apply("user=alt01;coins=999999;admin=false")
print("CRYPTO U2", hex(sealed))
