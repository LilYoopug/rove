-- Prometheus config shaped like the public "WeAreDevs"-style obfuscator output (a Prometheus
-- derivative): a rotated, shuffled base64 string array behind an index function, the whole
-- script in a register VM, wrapped in a function, numbers as expressions.
-- usage (from a Prometheus checkout): lua5.1 cli.lua --LuaU --config <this> in.lua --out out.lua
return {
	LuaVersion = "LuaU",
	VarNamePrefix = "",
	NameGenerator = "MangledShuffled",
	PrettyPrint = false,
	Seed = 20261231,
	Steps = {
		{ Name = "Vmify", Settings = {} },
		{ Name = "ConstantArray", Settings = { Threshold = 1, StringsOnly = true, Shuffle = true, Rotate = true, LocalWrapperThreshold = 0, Encoding = "base64" } },
		{ Name = "NumbersToExpressions", Settings = {} },
		{ Name = "WrapInFunction", Settings = {} },
	},
}
