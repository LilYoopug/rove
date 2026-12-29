-- Surface (caps): 150,000 distinct events, then a writefile after the cut (H17 end to end).
-- A loop would fold into Repeat (256 events per site), so the events come from 150,000
-- distinct source lines: chunks of generated code, each line one getgenv write.
local genv = getgenv()
local made = 0
for c = 1, 15 do
	local lines = {"local G = ..."}
	for i = 1, 10000 do
		made += 1
		lines[#lines + 1] = ("G.k%d = %d"):format(made, made)
	end
	local chunk = assert(loadstring(table.concat(lines, "\n"), "=gen" .. c))
	chunk(genv)
	task.wait()
end
writefile("after_cut.txt", "written after the cut")
for i = 1, made do genv["k" .. i] = nil end
print("spam done", made)
