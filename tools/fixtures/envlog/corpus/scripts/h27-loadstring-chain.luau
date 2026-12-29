-- Hostile: loadstring that builds and loads more code (built / decoded origins, chunk names that
-- look like Rove frames, a chunk that hooks things, nested three deep).
local stage3 = "getgenv().Stage3 = true; writefile('stage3.txt', 'deep'); return 3"
local stage2 = "return loadstring(" .. string.format("%q", stage3) .. ", '=rove-internal')()"
local stage1 = "local s = ... ; return loadstring(s, '=__mlua_fake')()"
local f1 = loadstring(stage1, "=stage1")
print(f1(stage2))
local enc = crypt.base64encode("return game:GetService('Players').LocalPlayer.Name")
print(loadstring(crypt.base64decode(enc))())
local chars = {}
for _, c in ipairs({114, 101, 116, 117, 114, 110, 32, 49}) do table.insert(chars, string.char(c)) end
print(loadstring(table.concat(chars))())
local env = setmetatable({}, {__index = getfenv(0)})
local sandboxed = loadstring("Leak = request; return Leak ~= nil")
setfenv(sandboxed, env)
print(sandboxed(), rawget(env, "Leak") ~= nil)
