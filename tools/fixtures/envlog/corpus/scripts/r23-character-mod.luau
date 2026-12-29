-- Realistic: speed / jump / fly-ish character modifications and gravity.
local lp = game:GetService("Players").LocalPlayer
local char = lp.Character or lp.CharacterAdded:Wait()
local hum = char:FindFirstChildOfClass("Humanoid")
local hrp = char:FindFirstChild("HumanoidRootPart")
hum.WalkSpeed = 100
hum.JumpPower = 150
hum.HipHeight = 5
workspace.Gravity = 20
if hrp then
	hrp.CFrame = hrp.CFrame + Vector3.new(0, 50, 0)
	hrp.Velocity = Vector3.new(0, 100, 0)
	hrp.CanCollide = false
end
for _ = 1, 30 do
	if hrp then hrp.CFrame = hrp.CFrame * CFrame.new(0, 0, -1) end
	task.wait()
end
print("noclip fly done")
