-- Surface (console): rconsole* family, informational only.
if rconsolecreate then rconsolecreate() end
if rconsolename then rconsolename("Corpus Console") end
rconsoleprint("hello console\n")
if rconsolewarn then rconsolewarn("a warning") end
if rconsoleinfo then rconsoleinfo("info") end
if rconsoleclear then rconsoleclear() end
local typed = rconsoleinput and rconsoleinput() or ""
print("typed", #typed)
if rconsoledestroy then rconsoledestroy() end
