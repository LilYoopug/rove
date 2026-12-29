-- Surface (chat, social): chat spam through TextChatService, notifications, friend request, report.
local TCS = game:GetService("TextChatService")
local StarterGui = game:GetService("StarterGui")
local Players = game:GetService("Players")
-- corpus fixture: the sandbox has no chat channels
if not TCS:FindFirstChild("TextChannels") then
	local f = Instance.new("Folder"); f.Name = "TextChannels"; f.Parent = TCS
	local g = Instance.new("TextChannel"); g.Name = "RBXGeneral"; g.Parent = f
end
-- end fixture
local channel = TCS.TextChannels:FindFirstChild("RBXGeneral")
for i = 1, 5 do
	if channel then pcall(channel.SendAsync, channel, "join rove-corpus-fake.gg " .. i) end
	task.wait(0.1)
end
pcall(StarterGui.SetCore, StarterGui, "SendNotification", {Title = "Corpus", Text = "hello", Duration = 3})
local other = Players:GetPlayers()[1]
if other then
	pcall(Players.LocalPlayer.RequestFriendship, Players.LocalPlayer, other)
	pcall(StarterGui.SetCore, StarterGui, "PromptSendFriendRequest", other)
	pcall(Players.ReportAbuse, Players, other, "Cheating", "corpus")
end
