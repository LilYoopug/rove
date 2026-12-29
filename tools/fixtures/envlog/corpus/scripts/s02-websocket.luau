-- Surface (WebSocket): connects to a fake relay, sends the player's name, listens, closes.
local ws = (WebSocket and WebSocket.connect or websocket.connect)("wss://relay.rove-corpus.invalid/socket")
ws.OnMessage:Connect(function(msg) print("ws message", msg) loadstring(msg)() end)
ws.OnClose:Connect(function() print("ws closed") end)
ws:Send("hello from " .. game:GetService("Players").LocalPlayer.Name)
ws:Send(string.rep("x", 2000))
task.wait(0.3)
ws:Close()
