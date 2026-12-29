-- Realistic: a config/save system that writes, appends, lists, reads and deletes files.
local HttpService = game:GetService("HttpService")
local folder = "CorpusHub"
if not isfolder(folder) then makefolder(folder) end
makefolder(folder .. "/configs")
local config = {walkspeed = 32, esp = true, keybind = "RightShift", list = {1, 2, 3}}
writefile(folder .. "/configs/default.json", HttpService:JSONEncode(config))
appendfile(folder .. "/log.txt", os.date("!%Y-%m-%d") .. " started\n")
appendfile(folder .. "/log.txt", "loaded config\n")
for _, path in ipairs(listfiles(folder .. "/configs")) do
	local data = HttpService:JSONDecode(readfile(path))
	print(path, data.walkspeed)
end
print(isfile(folder .. "/log.txt"), isfolder(folder))
delfile(folder .. "/log.txt")
writefile(folder .. "/big.bin", string.rep("\0\1\2\255", 4096))
delfolder(folder .. "/configs")
