-- Surface (callbacks): OnClientInvoke assignment, BindToRenderStep, setcallbackvalue, getcallbackvalue.
local rf = Instance.new("RemoteFunction")
rf.OnClientInvoke = function(...) print("server asked", ...) return true end
local RunService = game:GetService("RunService")
local frames = 0
RunService:BindToRenderStep("CorpusStep", Enum.RenderPriority.Camera.Value, function() frames += 1 end)
task.wait(0.3)
RunService:UnbindFromRenderStep("CorpusStep")
local bf = Instance.new("BindableFunction")
bf.OnInvoke = function() return "game" end
if getcallbackvalue then print(pcall(getcallbackvalue, bf, "OnInvoke")) end
if setcallbackvalue then pcall(setcallbackvalue, bf, "OnInvoke", function() return "hijacked" end) end
print(bf:Invoke(), frames > 0)
