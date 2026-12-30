-- Loops: a counted loop past the site budget (256) is one loop, a loop body
-- of two statements folds as a whole (the digits of a string count too), and
-- task.wait's measured time (14-19 ms for 0.01) does not break a fold.
local part = Instance.new("Part")
for i = 1, 300 do part:SetAttribute("Step", i) end
for i = 1, 40 do
	part.Name = "P" .. i
	task.wait(0.01)
end
for _ = 1, 10 do task.wait(0.01) end
for i = 1, 20 do print("tick", i) end
print("after")
