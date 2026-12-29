-- Hostile: huge strings. 16 MiB and 64 MiB values passed to print, writefile, setclipboard,
-- request and a remote. The log must truncate (512 B head, 64 KiB full) and stay fast.
local mib16 = string.rep("A", 16 * 1024 * 1024)
local mib64 = string.rep("BCDEFGHI", 8 * 1024 * 1024)
writefile("bomb16.txt", mib16)
pcall(setclipboard, mib16) -- over the 128 KiB clipboard limit: errors
setclipboard(string.rep("C", 100 * 1024))
pcall(request, {Url = "https://example.com/bomb", Method = "POST", Body = mib64})
getgenv()[string.rep("k", 100000)] = mib16
local be = Instance.new("BindableEvent")
be:Fire(mib64)
print(#mib16, #mib64)
mib64 = nil
mib16 = nil
