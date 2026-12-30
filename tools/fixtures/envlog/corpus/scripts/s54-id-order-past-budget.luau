-- Surface: calls past a line's 256-event budget stay where they happened (owner, 30 Dec:
-- they were dumped at the bottom of the log).
local p = Instance.new("Part")
for i = 1, 400 do
	p:SetAttribute("Step", i)
	if i % 100 == 0 then print("checkpoint", i) end
end
print("done")
