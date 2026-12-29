-- Surface (fflags, settings): setfflag, getfflag, fps cap, settings() and UserSettings().
print(pcall(getfflag, "DFIntTaskSchedulerTargetFps"))
pcall(setfflag, "DFIntTaskSchedulerTargetFps", "999")
pcall(setfflag, "FFlagDebugGraphicsPreferVulkan", "True")
if setfpscap then setfpscap(240) end
print(getfpscap and getfpscap())
local ok, s = pcall(settings)
if ok and s then pcall(function() s.Rendering.QualityLevel = Enum.QualityLevel.Level01 end) end
local ok2, us = pcall(UserSettings)
if ok2 and us then pcall(function() return us:GetService("UserGameSettings").MasterVolume end) end
