-- Hostile: strings that try to break the .lua/text renderers (R8): newlines, ]], --[[, CR,
-- NUL, bidi overrides, invalid UTF-8, keywords and odd names as keys and instance names.
local weird = {
	"line1\nline2",
	"close ]] and ]=] and ]==]",
	"--[[ open comment",
	"cr\rcarriage",
	"nul\0byte",
	"bidi \u{202E}gnp.exe\u{202C} rlo",
	"\255\254 invalid utf8 \192\128",
	"tab\tand\\backslash\"quote'",
	"emoji \u{1F600}",
	"]]--print('escaped')--[[",
}
local genv = getgenv()
for i, s in ipairs(weird) do
	genv["weird" .. i] = s
	genv[s] = i
end
for _, kw in ipairs({"end", "function", "local", "nil", "return", "and", "goto", "continue", "type", "game", "_G", "R"}) do
	genv[kw] = kw
end
local part = Instance.new("Part")
part.Name = "evil\n]]--[[\u{202E}name"
part.Parent = workspace
writefile("weird\nname]].txt", table.concat(weird, "|"))
local be = Instance.new("BindableEvent")
be:Fire(table.unpack(weird))
print(#weird)
