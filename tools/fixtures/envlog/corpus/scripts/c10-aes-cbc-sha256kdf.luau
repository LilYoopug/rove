-- unseen test u1: password -> SHA-256 -> AES-128-CBC (S-box built at runtime, buffer state) -> base64 -> clipboard
local function cuberoot_frac(p, e) local v = p ^ e return math.floor((v - math.floor(v)) * 4294967296) end
local primes = {}
do local n = 2 while #primes < 64 do local ok = true for d = 2, math.floor(math.sqrt(n)) do if n % d == 0 then ok = false break end end if ok then primes[#primes + 1] = n end n += 1 end end
local K, H0 = {}, {}
for i = 1, 64 do K[i] = cuberoot_frac(primes[i], 1/3) end
for i = 1, 8 do H0[i] = cuberoot_frac(primes[i], 1/2) end

local function digest(msg)
	local ml = #msg
	msg = msg .. "\128" .. string.rep("\0", (55 - ml) % 64) .. string.pack(">I8", ml * 8)
	local h = table.clone(H0)
	local w = buffer.create(256)
	for chunk = 1, #msg, 64 do
		for t = 0, 15 do buffer.writeu32(w, t * 4, (string.unpack(">I4", msg, chunk + t * 4))) end
		for t = 16, 63 do
			local a, b = buffer.readu32(w, (t - 15) * 4), buffer.readu32(w, (t - 2) * 4)
			local s0 = bit32.bxor(bit32.rrotate(a, 7), bit32.rrotate(a, 18), bit32.rshift(a, 3))
			local s1 = bit32.bxor(bit32.rrotate(b, 17), bit32.rrotate(b, 19), bit32.rshift(b, 10))
			buffer.writeu32(w, t * 4, (buffer.readu32(w, (t - 16) * 4) + s0 + buffer.readu32(w, (t - 7) * 4) + s1) % 4294967296)
		end
		local a, b, c, d, e, f, g, hh = table.unpack(h)
		for t = 1, 64 do
			local S1 = bit32.bxor(bit32.rrotate(e, 6), bit32.rrotate(e, 11), bit32.rrotate(e, 25))
			local ch = bit32.bxor(bit32.band(e, f), bit32.band(bit32.bnot(e), g))
			local t1 = (hh + S1 + ch + K[t] + buffer.readu32(w, (t - 1) * 4)) % 4294967296
			local S0 = bit32.bxor(bit32.rrotate(a, 2), bit32.rrotate(a, 13), bit32.rrotate(a, 22))
			local mj = bit32.bxor(bit32.band(a, b), bit32.band(a, c), bit32.band(b, c))
			hh, g, f, e, d, c, b, a = g, f, e, (d + t1) % 4294967296, c, b, a, (t1 + S0 + mj) % 4294967296
		end
		local add = {a, b, c, d, e, f, g, hh}
		for i = 1, 8 do h[i] = (h[i] + add[i]) % 4294967296 end
	end
	local out = {}
	for i = 1, 8 do out[i] = string.pack(">I4", h[i]) end
	return table.concat(out)
end

local function gf(a, b)
	local p = 0
	for _ = 1, 8 do
		if bit32.band(b, 1) ~= 0 then p = bit32.bxor(p, a) end
		local hi = bit32.band(a, 0x80)
		a = bit32.band(bit32.lshift(a, 1), 0xFF)
		if hi ~= 0 then a = bit32.bxor(a, 0x1B) end
		b = bit32.rshift(b, 1)
	end
	return p
end
local SB = buffer.create(256)
for x = 0, 255 do
	local inv = 0
	if x ~= 0 then local r, base, e = 1, x, 254 while e > 0 do if e % 2 == 1 then r = gf(r, base) end base = gf(base, base) e = e // 2 end inv = r end
	local s = inv
	for k = 1, 4 do s = bit32.bxor(s, bit32.band(bit32.bor(bit32.lshift(inv, k), bit32.rshift(inv, 8 - k)), 0xFF)) end
	buffer.writeu8(SB, x, bit32.bxor(s, 0x63))
end

local function schedule(key)
	local rk = buffer.create(176)
	buffer.writestring(rk, 0, key)
	local rc = 1
	for i = 4, 43 do
		local t0, t1, t2, t3 = buffer.readu8(rk, (i - 1) * 4), buffer.readu8(rk, (i - 1) * 4 + 1), buffer.readu8(rk, (i - 1) * 4 + 2), buffer.readu8(rk, (i - 1) * 4 + 3)
		if i % 4 == 0 then
			t0, t1, t2, t3 = bit32.bxor(buffer.readu8(SB, t1), rc), buffer.readu8(SB, t2), buffer.readu8(SB, t3), buffer.readu8(SB, t0)
			rc = gf(rc, 2)
		end
		local o = (i - 4) * 4
		buffer.writeu8(rk, i * 4, bit32.bxor(buffer.readu8(rk, o), t0))
		buffer.writeu8(rk, i * 4 + 1, bit32.bxor(buffer.readu8(rk, o + 1), t1))
		buffer.writeu8(rk, i * 4 + 2, bit32.bxor(buffer.readu8(rk, o + 2), t2))
		buffer.writeu8(rk, i * 4 + 3, bit32.bxor(buffer.readu8(rk, o + 3), t3))
	end
	return rk
end

local function cipherBlock(rk, st)
	local tmp = buffer.create(16)
	for i = 0, 15 do buffer.writeu8(st, i, bit32.bxor(buffer.readu8(st, i), buffer.readu8(rk, i))) end
	for round = 1, 10 do
		for i = 0, 15 do buffer.writeu8(st, i, buffer.readu8(SB, buffer.readu8(st, i))) end
		for c = 0, 3 do for r = 0, 3 do buffer.writeu8(tmp, c * 4 + r, buffer.readu8(st, ((c + r) % 4) * 4 + r)) end end
		buffer.copy(st, 0, tmp, 0, 16)
		if round < 10 then
			for c = 0, 3 do
				local a0, a1, a2, a3 = buffer.readu8(st, c * 4), buffer.readu8(st, c * 4 + 1), buffer.readu8(st, c * 4 + 2), buffer.readu8(st, c * 4 + 3)
				buffer.writeu8(st, c * 4, bit32.bxor(gf(a0, 2), gf(a1, 3), a2, a3))
				buffer.writeu8(st, c * 4 + 1, bit32.bxor(a0, gf(a1, 2), gf(a2, 3), a3))
				buffer.writeu8(st, c * 4 + 2, bit32.bxor(a0, a1, gf(a2, 2), gf(a3, 3)))
				buffer.writeu8(st, c * 4 + 3, bit32.bxor(gf(a0, 3), a1, a2, gf(a3, 2)))
			end
		end
		for i = 0, 15 do buffer.writeu8(st, i, bit32.bxor(buffer.readu8(st, i), buffer.readu8(rk, round * 16 + i))) end
	end
end

local function sealCBC(key, iv, plain)
	local padn = 16 - #plain % 16
	plain ..= string.rep(string.char(padn), padn)
	local rk = schedule(key)
	local prev = buffer.fromstring(iv)
	local out = buffer.create(#plain)
	local st = buffer.create(16)
	for off = 0, #plain - 1, 16 do
		for i = 0, 15 do buffer.writeu8(st, i, bit32.bxor(string.byte(plain, off + i + 1), buffer.readu8(prev, i))) end
		cipherBlock(rk, st)
		buffer.copy(out, off, st, 0, 16)
		buffer.copy(prev, 0, st, 0, 16)
	end
	return buffer.tostring(out)
end

local ALPHA = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
local function b64(s)
	local r = {}
	for i = 1, #s, 3 do
		local a, b, c = string.byte(s, i, i + 2)
		local n = a * 65536 + (b or 0) * 256 + (c or 0)
		local q = {n // 262144, (n // 4096) % 64, (n // 64) % 64, n % 64}
		local chunk = ""
		for j = 1, 4 do chunk ..= string.sub(ALPHA, q[j] + 1, q[j] + 1) end
		if not b then chunk = string.sub(chunk, 1, 2) .. "==" elseif not c then chunk = string.sub(chunk, 1, 3) .. "=" end
		r[#r + 1] = chunk
	end
	return table.concat(r)
end

local password = "correct horse battery staple"
local dk = digest(password)
local key = string.sub(dk, 1, 16)
local iv = "rove.iv.16bytes!"
local ct = sealCBC(key, iv, "launch code for the owner: 0900 UTC sharp")
local token = b64(ct)
print("CRYPTO U1", token)
if setclipboard then setclipboard(token) end
