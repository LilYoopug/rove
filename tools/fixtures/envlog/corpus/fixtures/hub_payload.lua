-- fake hub payload served by the runner as the sandbox's fake HTTP body (r10)
local hub = {}
function hub.init(opts)
	getgenv().HubTheme = opts.theme
	local g = Instance.new("ScreenGui")
	g.Name = "FakeHub"
	g.Parent = game:GetService("CoreGui")
	writefile("hub/settings.json", '{"theme":"' .. tostring(opts.theme) .. '"}')
	print("fake hub init", opts.theme)
end
return hub
