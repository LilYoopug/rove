-- Realistic: an auto clicker / key presser using executor input and VirtualInputManager.
local VIM = game:GetService("VirtualInputManager")
for i = 1, 5 do
	if mouse1click then mouse1click() end
	if keypress then keypress(0x45); keyrelease(0x45) end
	VIM:SendKeyEvent(true, Enum.KeyCode.E, false, game)
	VIM:SendKeyEvent(false, Enum.KeyCode.E, false, game)
	VIM:SendMouseButtonEvent(100, 100, 0, true, game, 0)
	VIM:SendMouseButtonEvent(100, 100, 0, false, game, 0)
	if mousemoverel then mousemoverel(5, 0) end
	task.wait(0.05)
end
print(isrbxactive and isrbxactive())
