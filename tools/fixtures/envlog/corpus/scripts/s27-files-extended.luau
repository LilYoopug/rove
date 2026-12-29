-- Surface (files, the less common ones): readfilechunk, getfileinfo, dofile, fs.* aliases,
-- setworkspacequota, getcustomasset on a written file.
writefile("ext/a.lua", "return 'from dofile'")
print(pcall(dofile, "ext/a.lua"))
if readfilechunk then print(pcall(readfilechunk, "ext/a.lua", 0, 6)) end
if getfileinfo then print(pcall(getfileinfo, "ext/a.lua")) end
if fs and fs.writefile then pcall(fs.writefile, "ext/fs.txt", "via fs") end
if setworkspacequota then pcall(setworkspacequota, 1024 * 1024 * 1024) end
writefile("ext/img.png", "\137PNG\r\n\26\n")
print(pcall(getcustomasset, "ext/img.png"))
print(pcall(delfolder, "ext"))
