-- Surface (comm and parallel): comm channels, isparallel, run_on_actor, getactors.
print("parallel", isparallel and isparallel())
if create_comm_channel then
	local id, ev = create_comm_channel()
	if ev then ev.Event:Connect(function(m) print("comm", m) end) ev:Fire("ping") end
	if get_comm_channel then print(pcall(get_comm_channel, id)) end
end
local actors = getactors and getactors() or {}
if run_on_actor and actors[1] then
	pcall(run_on_actor, actors[1], "print('on actor')")
end
print("actors", #actors)
