# `.lua` reconstruction: output spec

The authority is `~/relcheck/envlog/DESIGN.md` §13 (interface, guard line,
comment sanitising, budgets, `Repeat`, sentinels) together with the headline
example in the owner's request:

```lua
-- Rove env log: <script name>, <mode>, <place/sandbox>, <date>
do return end -- Rove: this file is a log; delete this line to run it
local Players = game:GetService("Players")
local LocalPlayer = Players.LocalPlayer
local remote = game:GetService("ReplicatedStorage").Remotes.Buy  -- RemoteEvent
remote:FireServer("Sword", 1)
request({Url = "https://discord.com/api/webhooks/…", Method = "POST", Body = "<rove:body 412 B sha256:…>"})  -- !! webhook
writefile("config.json", "<2.1 KB>")
task.spawn(function() ... end)  -- thread 3, line 42
local chunk = loadstring(source) -- "<rove:code 11.2 KB sha256:ab12… from https://…>" (not dumped)
```

Rules: variables are named from what they hold; repeated values reuse the
same local; constants are inlined as Luau literals; Instances as their
GetService/FindFirstChild/WaitForChild chain; loops collapsed (`-- x37`);
threads as `task.spawn` blocks; comments carry source lines and flags
(`!! cookie`, `!! webhook`, `!! file write`, `!! teleport`). The output must
compile with Luau. The reconstructor builder (#2) owns this file.
