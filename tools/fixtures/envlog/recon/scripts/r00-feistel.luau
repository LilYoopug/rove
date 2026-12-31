local keys = {
    math.random(0, 65535),
    math.random(0, 65535),
    math.random(0, 65535)
}

local function mix(value, round)
    local k = keys[((round - 1) % #keys) + 1]

    local x = (value * 197 + k + round * 313) % 65536
    x = bit32.bxor(x, bit32.rshift(x, 5))
    x = bit32.bxor(x, bit32.lshift(x, 3))

    return x % 256
end

local function encrypt(left, right)
    for round = 1, 12 do
        left, right = right, bit32.bxor(left, mix(right, round))
    end

    return string.char(left, right)
end

local encrypted = encrypt(13 * 8, 7 * 15)

local output = {}

for i = 1, #encrypted do
    output[i] = string.format("%02X", string.byte(encrypted, i))
end

print("Ciphertext:", table.concat(output))
