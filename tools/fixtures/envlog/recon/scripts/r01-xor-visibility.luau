-- Rove Encryption Visibility Test

local plaintext = "hi"
local key = "rove"

local function encrypt(input, secret)
    local result = {}

    for i = 1, #input do
        local byte = string.byte(input, i)
        local keyByte = string.byte(secret, ((i - 1) % #secret) + 1)

        local encrypted = bit32.bxor(byte, keyByte)
        result[i] = string.char(encrypted)
    end

    return table.concat(result)
end

local function toHex(input)
    local result = {}

    for i = 1, #input do
        result[i] = string.format("%02x", string.byte(input, i))
    end

    return table.concat(result)
end

local ciphertext = encrypt(plaintext, key)
local encoded = toHex(ciphertext)
local decrypted = encrypt(ciphertext, key)

print("Original:", plaintext)
print("Key:", key)
print("Encrypted:", encoded)
print("Decrypted:", decrypted)
print("Success:", decrypted == plaintext)
