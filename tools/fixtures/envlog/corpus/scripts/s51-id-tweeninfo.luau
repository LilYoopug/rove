-- Surface: TweenInfo values are read from the TweenInfo itself (owner, 30 Dec: the log
-- always said 1, Linear, In, 0, false, 0).
local TweenService = game:GetService("TweenService")
local part = Instance.new("Part")
part.Parent = workspace
local info = TweenInfo.new(2.5, Enum.EasingStyle.Quad, Enum.EasingDirection.Out, 3, true, 0.25)
TweenService:Create(part, info, {Transparency = 0.5}):Play()
TweenService:Create(part, TweenInfo.new(0.75, Enum.EasingStyle.Bounce, Enum.EasingDirection.InOut), {Transparency = 1})
