-- Surface (hidden properties, physics): sethiddenproperty, setsimulationradius, setscriptable, network ownership.
local lp = game:GetService("Players").LocalPlayer
local hrp = lp.Character and lp.Character:FindFirstChild("HumanoidRootPart")
print(pcall(gethiddenproperty, workspace, "StreamingTargetRadius"))
pcall(sethiddenproperty, lp, "SimulationRadius", 1e9)
pcall(sethiddenproperty, lp, "MaximumSimulationRadius", 1e9)
if setsimulationradius then setsimulationradius(1e9, 1e9) end
print(pcall(setscriptable, workspace, "StreamingTargetRadius", true))
if hrp and isnetworkowner then print("owner", isnetworkowner(hrp)) end
local part = workspace:FindFirstChild("Passive_00003")
if part then pcall(function() part.CustomPhysicalProperties = PhysicalProperties.new(100, 0, 0) end) end
