-- Surface (Rove client API and misc executor calls): client.*, decompile, getcallingscript,
-- checkcaller, version, task.synchronize/desynchronize, messagebox (pcall'd).
if client then
	for _, k in ipairs({"scriptStatus", "propertyOrigin", "snapshot"}) do
		if type(client[k]) == "function" then print(k, pcall(client[k])) end
	end
end
print(checkcaller(), pcall(getcallingscript))
print(version and version(), identifyexecutor())
local ls = Instance.new("LocalScript")
print(pcall(decompile, ls))
pcall(task.desynchronize)
pcall(task.synchronize)
print(pcall(getscripthash, ls))
