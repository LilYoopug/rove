-- Surface (kick): the script kicks its own player. Last thing it does; the run may end client_ended.
local lp = game:GetService("Players").LocalPlayer
print("about to kick")
task.wait(0.2)
lp:Kick("corpus: self kick")
