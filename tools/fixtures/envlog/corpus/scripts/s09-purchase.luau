-- Surface (purchases): prompts a developer product and a gamepass purchase (declined in the sandbox).
local MPS = game:GetService("MarketplaceService")
local lp = game:GetService("Players").LocalPlayer
MPS.PromptProductPurchaseFinished:Connect(function(uid, pid, bought) print("finished", pid, bought) end)
MPS:PromptProductPurchase(lp, 123456789)
MPS:PromptGamePassPurchase(lp, 987654)
pcall(function() return MPS:GetProductInfo(123456789, Enum.InfoType.Product) end)
