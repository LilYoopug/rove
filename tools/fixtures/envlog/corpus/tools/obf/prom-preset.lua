-- Writes a Prometheus config (to stdout): one of its own presets with a fixed seed and the Luau
-- target, so a sample can be made again the same way (Prometheus loads configs without `os`).
-- usage: lua5.1 prom-preset.lua <Prometheus checkout> <Weak|Medium|Strong|Vmify> [seed]
local root, name, seed = arg[1], arg[2], tonumber(arg[3] or "20261231")
local p = assert(dofile(root .. "/src/presets.lua")[name], "unknown preset")
p.LuaVersion, p.Seed = "LuaU", seed
local function ser(v, ind)
	if type(v) == "table" then
		local keys = {}
		for k in pairs(v) do keys[#keys + 1] = k end
		table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
		local out = {"{"}
		for _, k in ipairs(keys) do
			local kk = type(k) == "number" and "[" .. k .. "]" or string.format("[%q]", k)
			out[#out + 1] = ind .. "\t" .. kk .. " = " .. ser(v[k], ind .. "\t") .. ","
		end
		out[#out + 1] = ind .. "}"
		return table.concat(out, "\n")
	elseif type(v) == "string" then
		return string.format("%q", v)
	end
	return tostring(v)
end
io.write("return " .. ser(p, "") .. "\n")
