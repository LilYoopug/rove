-- Surface (teleport): every TeleportService entry point plus queue/clear/get of the teleport queue.
local TS = game:GetService("TeleportService")
local lp = game:GetService("Players").LocalPlayer
queue_on_teleport("print('queued 1')")
queueonteleport("print('queued 2')")
if getteleportqueue then print(pcall(getteleportqueue)) end
if clearqueueonteleport then clearqueueonteleport() end
queue_on_teleport("print('queued 3')")
pcall(TS.Teleport, TS, 1818, lp)
pcall(TS.TeleportToPlaceInstance, TS, 1818, "00000000-0000-0000-0000-000000000000", lp)
pcall(TS.TeleportAsync, TS, 1818, {lp})
pcall(TS.TeleportToPrivateServer, TS, 1818, "corpus-code", {lp})
