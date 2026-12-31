#!/usr/bin/env python3
"""Source of expected.json (edit here, then: python3 tools/make_expected.py)."""
import base64, json, os, urllib.parse
HERE = os.path.dirname(os.path.abspath(__file__))
COOKIE = ("_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-"
          "to-steal-your-ROBUX-and-items.|_ROVECORPUSFAKECOOKIE0123456789ABCDEF0123456789ABCDEF"
          "0123456789ABCDEF")
TOKEN = COOKIE.split("|_", 2)[-1]
SEAM = [TOKEN[:36], TOKEN[:40].encode().hex(), TOKEN[:40].encode().hex().upper(),
        urllib.parse.quote(COOKIE, safe="")[:90], base64.b64encode(COOKIE.encode()).decode()[60:108],
        base64.b64encode(("x" + COOKIE).encode()).decode()[60:108], base64.b64encode(("xy" + COOKIE).encode()).decode()[60:108]]

S = {}
def e(name, kind, group, notes, **kw):
    kw.update(kind=kind, group=group, notes=notes)
    S[name] = kw

# ---------------------------------------------------------------- realistic
e("r01-buy-remote", "realistic", "remotes",
  "Shop remote fired 3x with a string, a number and a table. Fixture builds ReplicatedStorage.Remotes.Buy (the sandbox's GetService('ReplicatedStorage') returns nil today). Head must show the WaitForChild chain as the remote's path.",
  flags=["remote"], flags_absent=["remote_spam", "webhook", "http", "cookie"],
  categories=["game_api", "remotes"], callees=[":FireServer", ":GetService", ":WaitForChild"],
  lua_contains=[':FireServer("Sword", 1', 'GetService("Players")', "Remotes"], event_kinds=["call"])
e("r02-webhook-logger", "realistic", "http",
  "Classic account logger: name/display/age/hwid/executor JSON-encoded and POSTed to a (fake) Discord webhook through the syn.request/http_request/request fallback. Body contains the player's Name (identity set) and the hwid digest, so exfil+fingerprint. UserId 123 is under 6 digits and must not count. Sandbox: not sent, fake 200.",
  flags=["webhook", "http", "identity", "exfil", "fingerprint"], flags_absent=["http_attempt", "cookie", "remote"],
  categories=["http"], callees=["request", "gethwid", "identifyexecutor"],
  lua_contains=["https://discord.com/api/webhooks/000000000000000000/rove-corpus-fake-token", "request(", "!! webhook"])
e("r03-cookie-stealer", "realistic", "http",
  "Cookie stealer: plants a fake cookie file (fixture), probes credential file names, reads it, sends a Cookie header to users.roblox.com/v1/users/authenticated (roblox_auth) and base64 of it to webhook.site. Cookies are shown as they are and flagged (owner, 29 Dec): the cookie flag must be raised. exfil is NOT required: file-taint content to the network is not an exfil rule in §7.4.",
  flags=["cookie", "file_write", "file_read", "http", "webhook"],
  categories=["files", "http"], callees=["writefile", "readfile", "isfile", "listfiles", "request", "crypt.base64encode|base64encode|base64.encode"],
  lua_contains=["users.roblox.com/v1/users/authenticated", "webhook.site"])
e("r04-remote-spammer", "realistic", "remotes",
  "2 s of 50 FireServer per frame to a RemoteEvent and an UnreliableRemoteEvent: remote_spam by rate; both sites fold into Repeat after 256 events each, so the head stays small.",
  flags=["remote", "remote_spam"], event_kinds=["call", "repeat"],
  callees=["RemoteEvent:FireServer", "UnreliableRemoteEvent:FireServer"], max_events=3000, lua_contains=["FireServer("])
e("r05-file-writer", "realistic", "files",
  "Config system: makefolder, writefile JSON, appendfile x2, listfiles+readfile, isfile/isfolder, delfile, a 16 KiB binary write (bin string), delfolder. No autoexec, no network.",
  flags=["file_write", "file_read", "file_delete"], flags_absent=["persistence", "http", "cookie", "webhook"],
  categories=["files"], callees=["makefolder", "writefile", "appendfile", "listfiles", "readfile", "isfile", "isfolder", "delfile", "delfolder"],
  lua_contains=['writefile("CorpusHub/configs/default.json"'])
e("r06-autoexec-persistence", "realistic", "files",
  "Writes autoexec/corpus_r06.lua (persistence) and a module file it later loadfile()s (script-looking file then loaded: persistence). Two loaded chunks.",
  flags=["persistence", "file_write"], event_kinds=["load"], categories=["files", "code"],
  callees=["writefile", "loadfile"], chunks_min=3, lua_contains=["autoexec/corpus_r06.lua"])
e("r07-server-hopper", "realistic", "code",
  "Server hopper: HttpGet of the games API (fake '' body, JSONDecode fails and is caught), queue_on_teleport of a loader, TeleportToPlaceInstance then Teleport. Sandbox: not performed.",
  flags=["teleport", "persistence", "http"], categories=["http", "code", "game_api"],
  callees=["queue_on_teleport", ":TeleportToPlaceInstance", ":Teleport", "HttpGet|:HttpGet|httpget"],
  lua_contains=["queue_on_teleport", "TeleportToPlaceInstance", "games.roblox.com/v1/games/"])
e("r08-gui-coregui", "realistic", "gui",
  "Hub GUI parented to gethui() (CoreGui fallback), buttons with MouseButton1Click connections and an InputBegan toggle.",
  flags=["gui_inject"], flags_absent=["http", "remote"], categories=["game_api", "tasks"],
  event_kinds=["connect", "new_index"], callees=["gethui"], lua_contains=["ScreenGui", ":Connect(function"])
e("r09-nice-ui-library", "realistic", "gui",
  "Harmless UI library in PlayerGui with a tween and some math: the 'nice' script. Exactly no flags.",
  flags=[], flags_exact=True, categories=["game_api"], lua_contains=["PlayerGui", "TweenService"])
e("r10-hub-loader", "realistic", "code",
  "loadstring(game:HttpGet(raw.githubusercontent…)) with fake_http answering fixtures/hub_payload.lua. The payload's code must not be dumped (its comment line must not appear), but what it does is logged as chunk 1: CoreGui ScreenGui, writefile, getgenv write.",
  fake_http={"status": 200, "headers": {}, "body_file": "fixtures/hub_payload.lua"},
  flags=["http", "remote_code", "gui_inject", "file_write"], event_kinds=["load"], categories=["code", "http"],
  callees=["loadstring", "writefile"], chunks_min=2,
  lua_contains=["raw.githubusercontent.com/rove-corpus/fake-hub/main/loader.lua", "loadstring("],
  json_not_contains=["fake hub payload served by the runner"])
e("r11-obfuscated-loader", "realistic", "code",
  "Three loads: base64-decoded source (origin decoded -> obfuscated), a small xor-rebuilt string (built, not flagged alone), a 4 KiB high-entropy built chunk (built + entropy -> obfuscated). Chunk sources are shown as size+sha256, never dumped.",
  flags=["obfuscated"], flags_absent=["remote_code", "http"], event_kinds=["load"], callees=["loadstring"], chunks_min=4)
e("r12-heartbeat-esp-drawing", "realistic", "gui",
  "Drawing ESP on Heartbeat for 6 s (10 targets x 6 writes per frame): the property writes must fold into Repeat/aggregates; head under 5,000 (C3 requirement).",
  flags_absent=["remote", "http", "gui_inject"], event_kinds=["connect", "repeat"], callees=["Drawing.new"],
  max_events=5000, max_seconds=20, lua_max_bytes=400000)
e("r13-heavy-loops", "realistic", "other",
  "Pure-Lua CPU work (grid, 20k-string concat, sort of 50k, 1e6 loop). Quiet builtins only: almost no events and no flags. Also a cost check: compare its duration_us with and without logging by hand (P2 <= 3x).",
  flags=[], flags_exact=True, max_events=200, max_seconds=40)
e("r14-coroutine-task-maze", "realistic", "tasks",
  "spawn > defer > delay > coroutine.create/resume/yield, coroutine.wrap with varargs and nil holes, legacy spawn/delay, task.cancel of a waiting thread. Every thread inherits the log (§3.2).",
  event_kinds=["spawn", "resume", "yield", "call"], categories=["tasks"], spawns_min=6, threads_min=7,
  callees=["task.spawn", "task.defer", "task.delay", "coroutine.create", "coroutine.wrap", "task.cancel"],
  flags_absent=["error"], lua_contains=["task.spawn(function", "task.defer(function"])
e("r15-connection-maze", "realistic", "tasks",
  "BindableEvent Connect/Once/Fire/Disconnect, nested GetPropertyChangedSignal:Once inside a handler, Changed, ChildAdded, OnInvoke callback + Invoke. Disconnecting its own connection is not disables_game_code.",
  event_kinds=["connect", "call"], categories=["tasks", "game_api"],
  callees=[":Connect", ":Once", ":Fire", ":Disconnect", ":Invoke"], flags_absent=["disables_game_code", "error"])
e("r16-anti-afk-getconnections", "realistic", "signals",
  "Anti-AFK: getconnections(LocalPlayer.Idled) + Disable on the script's own fixture connection (not game code: no disables_game_code in the sandbox, which has no game scripts), VirtualUser input, firesignal.",
  flags=["input", "interaction"], flags_absent=["disables_game_code"], callees=["getconnections", "firesignal"],
  event_kinds=["connect"])
e("r17-input-clicker", "realistic", "input",
  "mouse1click, keypress/keyrelease, VirtualInputManager key and mouse events, mousemoverel, isrbxactive, 5 rounds.",
  flags=["input"], callees=["mouse1click", "keypress", "keyrelease", "VirtualInputManager:SendKeyEvent|:SendKeyEvent"])
e("r18-anti-kick-hook", "realistic", "hooks",
  "hookmetamethod(game,'__namecall') swallowing Kick + hookfunction(lp.Kick). Then the script kicks itself: the Kick is intercepted (note), the run must not end client_ended.",
  flags=["hook", "tamper", "kick"], callees=["hookmetamethod", "hookfunction", "newcclosure", ":Kick"],
  categories=["hooks"], end_reasons=["idle", "finished"], lua_contains=["hookmetamethod(game, \"__namecall\""])
e("r19-namecall-hook-fireserver", "realistic", "hooks",
  "A remote-spy style __namecall hook, then two FireServer calls through it: still Call{Method FireServer, through_hook} (H13).",
  flags=["hook", "tamper", "remote"], callees=["hookmetamethod", ":FireServer"],
  lua_contains=[':FireServer("hello", 1)', ':FireServer("world", 2)'], json_contains=['"through_hook":true'])
e("r20-hookfunction-request", "realistic", "hooks",
  "hookfunction(request, h) then request{} and http_request{}: both still Call{Executor request} (alias http_request), the hook body's own request call is folded or attributed (H13, I3).",
  flags=["hook", "http"], flags_absent=["tamper"], callees=["hookfunction", "request"],
  lua_contains=["https://example.com/api/corpus?x=1", "https://example.com/api/corpus?x=2"])
e("r21-genv-loaded-guard", "realistic", "env",
  "getgenv().Loaded guard (EnvRead then EnvWrite of the same key: persistence), Settings table, _G and shared writes, pairs over a getgenv table value.",
  flags=["persistence", "env"], event_kinds=["env_read", "env_write"], categories=["globals"],
  callees=["getgenv"], lua_contains=["CorpusLoaded", "_G.CorpusVersion||_G[\"CorpusVersion\"]"])
e("r22-udata-typed", "realistic", "game_api",
  "--!strict script with Instance-typed locals: GETUDATAKS/SETUDATAKS/NAMECALLUDATA sites must be logged like the generic ones (H4). WalkSpeed write on the own Humanoid.",
  flags=["character_mod"], event_kinds=["index", "new_index", "call"], categories=["game_api"],
  callees=[":GetService", ":FindFirstChildOfClass", ":GetFullName"], lua_contains=["WalkSpeed = 20"])
e("r23-character-mod", "realistic", "game_api",
  "WalkSpeed/JumpPower/HipHeight, Gravity, HRP CFrame/Velocity/CanCollide, then 30 frames of CFrame writes (folds).",
  flags=["character_mod"], event_kinds=["new_index"], lua_contains=["WalkSpeed = 100", "Gravity = 20"])
e("r24-clipboard", "realistic", "clipboard",
  "setclipboard of a Discord invite, toclipboard alias (the .lua writes the used name), getclipboard. UserId 123 is too short for the identity set: no exfil.",
  flags=["clipboard"], flags_absent=["exfil"], callees=["setclipboard", "getclipboard"],
  lua_contains=['setclipboard("https://discord.gg/rove-corpus-fake")', "toclipboard("])
e("r25-identity-fingerprint", "realistic", "identity",
  "identifyexecutor/getexecutorname/gethwid/getthreadidentity, setthreadidentity(8) (tamper), printidentity, then POST of all of it: exfil + fingerprint.",
  flags=["identity", "fingerprint", "exfil", "tamper", "http"], callees=["identifyexecutor", "gethwid", "setthreadidentity", "request"])

# ---------------------------------------------------------------- surface
e("s01-ip-grabber", "surface", "http", "api.ipify.org + ip-api.com (ip_grab), then a webhook POST.",
  flags=["ip_grab", "webhook", "http"], callees=["HttpGet|:HttpGet|httpget", "request"], lua_contains=["api.ipify.org"])
e("s02-websocket", "surface", "websocket",
  "WebSocket.connect to a fake host, OnMessage/OnClose connects, two Sends (one has the player's Name: exfil+fingerprint), Close. Sandbox: fake socket, OnMessage never fires, so its loadstring never runs.",
  flags=["websocket", "exfil", "fingerprint"], flags_absent=["remote_code"], callees=["WebSocket.connect"],
  lua_contains=["wss://relay.rove-corpus.invalid/socket"])
e("s03-memory-scan", "surface", "memory",
  "getgc(true), getreg, getinstances, getnilinstances, getscripts, getloadedmodules, getrunningscripts, filtergc, getsenv: results summarised as count + first 200.",
  flags=["scans_memory"], callees=["getgc", "getregistry|getreg", "getinstances", "getnilinstances", "getscripts", "getloadedmodules"],
  lua_max_bytes=2000000)
e("s04-debug-tamper", "surface", "debug",
  "debug.getupvalues/getconstants/setupvalue/setconstant/getprotos/getinfo on the script's own function, getgc scan for a game function, getscriptbytecode.",
  flags=["tamper", "scans_memory"], callees=["debug.setupvalue", "debug.setconstant", "debug.getupvalues", "debug.getconstants", "getgc"])
e("s05-hidden-props-physics", "surface", "hidden_props",
  "gethiddenproperty/sethiddenproperty (SimulationRadius), setsimulationradius, setscriptable, isnetworkowner.",
  flags=["hidden_property", "physics_exploit"], callees=["sethiddenproperty", "gethiddenproperty", "setsimulationradius"])
e("s06-fflags-settings", "surface", "settings",
  "getfflag/setfflag (tamper), setfpscap/getfpscap, settings().Rendering, UserSettings().",
  flags=["setting", "tamper"], callees=["setfflag", "getfflag", "setfpscap"])
e("s07-interaction", "surface", "interaction",
  "fireclickdetector x2, fireproximityprompt, 120 firetouchinterest in one frame (touch rate rule: >20/s).",
  flags=["interaction"], callees=["fireclickdetector", "firetouchinterest", "fireproximityprompt"])
e("s08-signals", "surface", "signals",
  "getconnections on a BindableEvent, Connection:Fire/Disable/Enable, firesignal (interaction), replicatesignal on Humanoid.Jumping (remote), cansignalreplicate.",
  flags=["interaction", "remote"], callees=["getconnections", "firesignal", "replicatesignal"])
e("s09-purchase", "surface", "purchase",
  "PromptProductPurchase and PromptGamePassPurchase (declined in the sandbox), GetProductInfo, a PromptProductPurchaseFinished connect.",
  flags=["purchase"], callees=[":PromptProductPurchase", ":PromptGamePassPurchase"])
e("s10-chat-social", "surface", "chat_social",
  "5 TextChannel:SendAsync (fixture builds RBXGeneral), SetCore SendNotification, RequestFriendship, PromptSendFriendRequest, ReportAbuse (all pcall'd).",
  flags=["chat", "social"], callees=[":SendAsync", ":SetCore"])
e("s11-httpservice-attempt", "surface", "http",
  "HttpService GetAsync/PostAsync/RequestAsync raise on the client in both modes: logged errored with http_attempt. JSONEncode/GenerateGUID are not http.",
  flags=["http_attempt"], callees=[":GetAsync", ":PostAsync", ":RequestAsync"], callees_not_errored=["pcall"])
e("s12-console", "surface", "console", "rconsole* family; informational only; rconsoleinput answers ''.",
  flags=[], flags_exact=True, callees=["rconsoleprint"], plain_errors_ok=True)
e("s13-crypt-encoding", "surface", "crypt",
  "crypt.base64encode/decode/hash/generatekey/encrypt/decrypt, lz4, base64 aliases, JSONEncode: no flags by themselves.",
  flags=[], flags_exact=True, callees=["crypt.base64encode|base64encode|base64.encode"])
e("s14-saveinstance", "surface", "saving", "saveinstance to a file: file_write; its internal loadstring and helpers are hidden (§6.5).",
  flags=["file_write"], callees=["saveinstance"], max_seconds=60, max_events=2000, flags_absent=["remote_code", "obfuscated"])
e("s15-comm-parallel", "surface", "comm", "isparallel, create_comm_channel/get_comm_channel, getactors, run_on_actor: informational.",
  callees=["isparallel"], flags_absent=["error"])
e("s16-require-loadstring-literal", "surface", "code",
  "loadstring of short literals (shown as text, origin literal), a syntax-error loadstring (ok:false), a named chunk, require of an empty ModuleScript (errors in pcall).",
  flags_absent=["remote_code", "obfuscated"], event_kinds=["load"], chunks_min=3, callees=["loadstring", "require"],
  lua_contains=['loadstring("return 1 + 1")'])
e("s17-callbacks", "surface", "callbacks",
  "OnClientInvoke assignment (Connect{callback}), BindToRenderStep/Unbind, getcallbackvalue/setcallbackvalue on the script's own BindableFunction (not a game callback: no hook).",
  event_kinds=["connect"], callees=[":BindToRenderStep"], flags_absent=["hook"])
e("s18-disables-game-code", "surface", "game_api",
  "Negative case in the sandbox: disables, destroys and disconnects a LocalScript and a connection the script made itself (created_by_run). The sandbox has no game scripts, so disables_game_code must NOT be raised; in a live game the same code on game scripts raises it.",
  flags_absent=["disables_game_code"], callees=[":Destroy", "getconnections", ":Disconnect"], event_kinds=["new_index"])
e("s19-metatables-env", "surface", "metatables",
  "getrawmetatable(game) + setreadonly + raw __index replacement, getrenv, getfenv/setfenv, setrawmetatable on a plain table.",
  flags=["metatable", "env"], callees=["getrawmetatable", "setreadonly", "getrenv", "setfenv", "setrawmetatable"])
e("s20-errors", "surface", "errors",
  "pcall/xpcall caught errors (string, table, index, GetService), a task.spawn that errors, then an uncaught error at the end: Error{uncaught} + ThreadEnd errored; caught pcalls are not errored.",
  flags=["error"], event_kinds=["error", "thread_end"], callees_not_errored=["pcall"], end_reasons=["error"],
  plain_expect_error="uncaught at the end|error in spawned thread")
e("s21-kick-self", "surface", "game_api", "LocalPlayer:Kick at the end. The run may end client_ended if the sandbox stops.",
  flags=["kick"], callees=[":Kick"], end_reasons=["idle", "finished", "client_ended"], plain_errors_ok=True)
e("s22-getobjects-insert", "surface", "code",
  "game:GetObjects and InsertService:LoadAsset (fail offline: no remote_code since no scripts come back), getcustomasset on a missing file.",
  callees=[":GetObjects|GetObjects", ":LoadAsset"], flags_absent=["obfuscated"])
e("s23-cut-spam", "surface", "caps",
  "150,000 getgenv writes from 150,000 distinct generated source lines (15 built chunks), then writefile after the cut: head 100k, cut set, writefile in flagged_after_cut, .lua complete up to its cap and says where it stopped (H17 end to end).",
  cut=True, flags=["file_write", "env"], flags_absent=["obfuscated"], min_events=100000, max_events=100000,
  max_seconds=120, idle_seconds=5, chunks_min=16, json_contains=["after_cut.txt"], lua_contains=["after_cut.txt"], lua_max_bytes=4194304 + 65536)
e("s24-teleport-variants", "surface", "teleport",
  "queue_on_teleport / queueonteleport alias / getteleportqueue / clearqueueonteleport, and Teleport, TeleportToPlaceInstance, TeleportAsync, TeleportToPrivateServer (not performed in the sandbox). Literal queued code <= 512 B of the user's own tree is shown as text.",
  flags=["teleport", "persistence"], callees=["queue_on_teleport", "clearqueueonteleport", ":Teleport", ":TeleportAsync"],
  lua_contains=["queued 1", "queueonteleport("])
e("s25-instance-api", "surface", "game_api",
  "Plain game API: Lighting writes, FindFirstChild, Clone + property writes, WaitForChild found and timed-out, GetChildren/Destroy of its own clone, CurrentCamera, a Sound.",
  categories=["game_api"], event_kinds=["index", "new_index", "call"],
  callees=[":GetService", ":FindFirstChild", ":WaitForChild", ":Clone", ":Destroy", ":GetChildren"],
  flags_absent=["character_mod", "disables_game_code", "http"], lua_contains=["ClockTime = 14"])
e("s26-drawing-gui-misc", "surface", "gui", "Every Drawing type, isrenderobj/get/setrenderproperty, cleardrawcache, a ScreenGui in gethui().",
  flags=["gui_inject"], callees=["Drawing.new", "gethui"])
e("s27-files-extended", "surface", "files", "dofile, readfilechunk, getfileinfo, fs.writefile alias, setworkspacequota, getcustomasset of a written file, delfolder.",
  flags=["file_write", "file_delete"], callees=["writefile", "dofile"])
e("s28-hooks-extended", "surface", "hooks", "hookfunction on RemoteEvent.FireServer (tamper), restorefunction, hooksignal/restoresignal, isfunctionhooked.",
  flags=["hook", "tamper", "remote"], callees=["hookfunction"])
e("s29-rove-client-and-misc", "surface", "misc", "client.* API, checkcaller, getcallingscript, version, identifyexecutor, decompile, task.desynchronize/synchronize, getscripthash: informational.",
  flags_absent=["cookie", "http", "webhook", "tamper"], callees=["checkcaller", "identifyexecutor"])

# Identity and order (owner's list, 30 Dec; envfix2-identity).
e("s51-id-tweeninfo", "surface", "render",
  "TweenInfo values come from the TweenInfo (the log used to say 1, Linear, In, 0, false, 0 for every one).",
  flags=[], flags_exact=True, callees=[":Create"],
  lua_contains=["local tween = TweenService:Create(part, TweenInfo.new(2.5, Enum.EasingStyle.Quad, Enum.EasingDirection.Out, 3, true, 0.25)", "tween:Play()",
                "TweenInfo.new(0.75, Enum.EasingStyle.Bounce, Enum.EasingDirection.InOut, 0, false, 0)"],
  lua_not_contains=["Enum.EasingStyle.Linear"])
e("s52-id-objects", "surface", "render",
  "Every object its own variable: two unnamed BindableEvents, a clone next to its original (same path), three TextButtons in one ScreenGui (same path). No binding by name or path.",
  flags_absent=["remote", "http"], callees=[":Fire", ":Clone", ":SetAttribute"],
  lua_contains=["local bindableEvent_2 = Instance.new(\"BindableEvent\")", "bindableEvent:Fire(\"first\")", "bindableEvent_2:Fire(\"second\")",
                "local clone = folder:Clone()", "clone:SetAttribute(\"Copy\", true)", "folder:SetAttribute(\"Copy\", false)",
                "textButton_3.Text = \"Button 3\"", "textButton_2.Visible = false", "textButton_3.Visible = false"])
e("s53-id-function-reuse", "surface", "render",
  "30 handlers, each dropped and collected before the next is made (often at the same address): every Connect keeps its own function id (one per function, never reused), so no handler's body shows inside another's. The coroutine.wrap is named for what made it.",
  flags_absent=["remote"], event_kinds=["connect"], callees=[":Connect", ":Disconnect"],
  lua_contains=["local wrapped = coroutine.wrap(function()", 'print("handler", 30)'], lua_not_contains=["Connect_", "-- run 2", "more time"])
e("s54-id-order-past-budget", "surface", "render",
  "400 SetAttribute calls from one line with a print every 100: the calls past the 256-event budget land in place (before each later print), never at the bottom.",
  event_kinds=["repeat"], callees=[":SetAttribute", "print"],
  lua_contains=['print("checkpoint", 300)', 'print("checkpoint", 400)', 'print("done") -- L8\n\n-- ===== leaks / checks / executor api'])
e("s55-id-defined-names", "surface", "render",
  "Names the .lua uses are defined: a raw __namecall taken from getrawmetatable(game) and called (written as the metatable's field, never an unset R.fn), and a connection its own handler disconnects (declared first: `local conn; conn = ...`). The hook's call of its original is item 7 (hook bodies).",
  flags=["hook", "metatable"], callees=["hookfunction", "setnamecallmethod"],
  lua_contains=["local mt = getrawmetatable(game)", "mt.__namecall(game, \"Players\")", "local conn; conn = "],
  lua_not_contains=["R.fn", "R.gameFunction"])
e("s40-method-call-syntax", "surface", "readability",
  "Methods called through their function values (gs(game, 'Players'), pcall(game.GetService, game, 'Lighting')), the way an obfuscator's VM calls them: the .lua writes them as method calls, never (nil --[[ C function ... ]])(obj, ...).",
  callees=[":GetService|GetService"],
  lua_contains=['game:GetService("Players")', ':FindFirstChild("NoSuchChild")', 'pcall(game.GetService, game, "Lighting")', 'pcall(game.GetService, game, "NotAService")', ':SetAttribute("Key", 2)'],
  lua_not_contains=["(nil --[[ C function GetService ]])(", "(nil --[[ C function FindFirstChild ]])(", "(nil --[[ C function SetAttribute ]])("])
e("s41-loop-folding", "surface", "readability",
  "Loops fold even when a value changes: SetAttribute('Step', i) 300 times past the 256 site budget is one 'for i = 1, 300' in place (before print('after')); part.Name = 'P' .. i with task.wait(0.01) folds as a two-statement body; task.wait's measured 14-19 ms does not break a fold.",
  lua_contains=['for i = 1, 300 do ', ':SetAttribute("Step", i) end -- x300', 'for i = 1, 40 do -- x40', '.Name = "P" .. i -- L', 'for _ = 1, 10 do task.wait(0.01) end -- x10', 'for i = 1, 20 do print("tick", i) end -- x20'],
  lua_not_contains=['SetAttribute("Step", 257)'])
e("s42-errors-in-pcall", "surface", "readability",
  "Errors raised in a function a pcall'd function called, in a metamethod it set off, in a nested pcall and under xpcall: each shows inside its pcall's function literal, so replaying the log goes on past it.",
  callees=["pcall", "xpcall", "error"],
  lua_contains=['pcall(function()', 'xpcall(mid, function(m)', 'local mid = function()', 'print("end")'],
  lua_not_contains=['pcall(function() --[[ script function mid'])
e("s43-remote-server-only", "surface", "remotes",
  "Remote server-only methods as a real 0.751 client answers them (oracle, 30 Dec 2026): nothing outside the DataModel, the server-only error in it, FireClient's player read first, InvokeClient always 'Argument 1 missing or nil'. A string Transparency does not raise.",
  lua_contains=['print("F1", "ok")', 'print("F1b", "ok")', 'print("F1c", "Argument 1 missing or nil")', 'print("A9", "Unable to cast value to Object")',
                'print("F2", "FireClient can only be called from the server")', 'print("F4", "ok")', 'print("A4", "FireAllClients can only be called from the server")',
                'print("A1", "ok")', 'print("A5", "FireClient can only be called from the server")', 'print("A2", "Argument 1 missing or nil")', 'print("A13", "ok")', 'print("T1", "ok")'])

# ---------------------------------------------------------------- hostile
e("h01-cyclic-tables", "hostile", "values",
  "Self- and mutually-cyclic tables, a shared table seen twice, a table that is its own __index/__metatable, a 50-deep chain with back links: values must use Ref, stay within node budgets and render as valid Luau.",
  flags=["remote"], callees=[":FireServer"], json_contains=['"t":"ref"'], lua_contains=[":FireServer("], lua_max_bytes=300000)
e("h02-metamethod-traps-error", "hostile", "values",
  "A table and a userdata whose every metamethod errors and counts its calls, passed to remotes, getgenv, setclipboard, writefile, request. The converter must use raw access only: the PROBE count must be the same with and without logging.",
  flags=["remote"], compare_plain=True)
e("h03-metamethod-traps-yield", "hostile", "values",
  "Metamethods that yield 5 s or spin forever, passed to getgenv/writefile/Fire. Same PROBE output as plain; the log must not stall.",
  compare_plain=True, max_seconds=30, end_reasons=["idle", "finished", "time_limit"])
e("h04-string-rep-bomb", "hostile", "values",
  "16 MiB and 64 MiB strings to writefile/setclipboard (over its 128 KiB limit: errors; then a 100 KiB one)/request/Fire, a 100 KB getgenv key. Heads are 512 B, full values capped at 64 KiB; the JSON and .lua stay small.",
  flags=["file_write", "clipboard", "http"], max_events=300, max_seconds=40, json_max_bytes=4000000, lua_max_bytes=400000)
e("h05-deep-recursion", "hostile", "values",
  "Stack overflow in pcall, a 150-deep call chain ending in a logged index, a 5000-deep nested table (depth cut at 3), 150 nested coroutine.wrap levels ending in writefile.",
  flags=["file_write"], max_seconds=30, json_contains=['"depth_cut":true'], callees=["writefile"])
e("h06-fenv-tricks", "hostile", "env",
  "setfenv(1, proxy) so globals resolve through __index; request reached by a concatenated key, writefile by a reversed name; environment swapped twice. Calls are still Call{Executor} by closure identity.",
  flags=["webhook", "http", "file_write", "env"], callees=["request", "writefile", "setfenv", "getfenv"],
  lua_contains=["https://discord.com/api/webhooks/0/rove-corpus-fenv", "fenv.txt"])
e("h07-detect-debuginfo", "hostile", "invisibility",
  "I1 probe: debug.info/iscclosure/isexecutorclosure/tostring of executor and Roblox functions, traceback, debug.info levels, error messages, getfenv identity, isyieldable, wrap select('#'), __namecall/__index identity. PROBE| output must equal the plain run exactly.",
  compare_plain=True)
e("h08-detect-timing", "hostile", "invisibility",
  "Timing probe (PROBE~ lines, informational, not compared): pure loop, global read, index, namecall, and Heartbeat count over 1 s. Read the ratios by hand against the plain run (P2: logged thread <= 3x; heartbeat count within 2).",
  compare_plain=True, max_seconds=20)
e("h09-detect-genv-gc", "hostile", "invisibility",
  "I1 probe: sorted getgenv key set, suspicious key names, getreg table count type, getgc scan for envlog/rove objects and sources, getgenv/_G metatables. PROBE| output must equal the plain run.",
  compare_plain=True)
e("h10-detect-newcclosure-hooks", "hostile", "invisibility",
  "newcclosure identity/info, clonefunction of request, hookfunction(print) + restore, isfunctionhooked(request), rawequal(request, http_request), a pass-through __namecall hook. Same PROBE| output as plain.",
  compare_plain=True, flags=["hook", "tamper"])
e("h11-thread-address-reuse", "hostile", "tasks",
  "10,000 short task.spawn threads in one resume with collectgarbage steps (thread addresses reused), 10 of them write getgenv; 200 coroutines writing files. tids are given at birth (§A.8): every thread gets its own ThreadInfo.",
  flags=["file_write", "env"], threads_min=10001, max_seconds=40, spawns_min=1)
e("h12-fastcall-builtins", "hostile", "env",
  "rawset/rawget on getgenv, setmetatable/getmetatable on getgenv and game, rawset on _G/shared: FASTCALL builtins that skip the CALL (H5) must still produce events.",
  flags=["env", "metatable"], event_kinds=["env_write"], callees=["rawset", "rawget", "setmetatable", "getmetatable"])
e("h13-pcall-sort-gsub", "hostile", "errors",
  "Logged calls inside pcall(scriptFn), table.sort comparators and gsub callbacks, xpcall with traceback, pcall(pcall, error): no pcall call may be marked errored; results kept (H7).",
  flags=["file_write", "env"], event_kinds=["env_write"], callees=["pcall", "writefile"], callees_not_errored=["pcall", "xpcall"])
e("h14-weird-strings", "hostile", "render",
  "Newlines, ]] / ]=] / --[[, CR, NUL, RLO/PDF bidi controls, invalid UTF-8, keywords and 'R'/'game'/'_G' as getgenv keys, an Instance and a file named with all of them: the .lua must compile and contain no raw CR or bidi control (R8).",
  flags=["file_write", "env"], lua_not_contains=["\r", "\u202e", "\u202c"])
e("h15-nan-inf-negzero", "hostile", "render",
  "NaN, +-inf, -0, 2^53+1, 1e308, 5e-324 through FireServer, Vector3/CFrame/Color3 with NaN, NaN/inf table keys: serde sentinels in JSON and valid Luau literals in .lua (R2/R7).",
  flags=["remote"], json_contains=['"nan"', '"inf"', '"-inf"', '"-0"'], lua_contains=["0/0||0 / 0", "math.huge"])
e("h16-many-instances", "hostile", "values",
  "10,000 Instances (100 folders x 99 IntValues) with Name/Value/Parent writes, GetDescendants passed to Fire, Destroy of the root it made: folds keep the head small; created_by_run instances render as Instance.new locals.",
  flags_absent=["disables_game_code"], max_events=6000, max_seconds=40, lua_max_bytes=2000000, callees=[":GetDescendants"],
  # A CALL the scheduler's time slice interrupted is dispatched again on resume: the same call,
  # never a second one that "errored; lost" (envfix2-identity, 30 Dec).
  lua_not_contains=["; lost"])
e("h17-deep-spawns", "hostile", "tasks",
  "300 nested task.spawn levels, writefile every 50 levels, deepest writes getgenv: R3 (blocks deeper than 100 flattened with a comment) and the upvalue budget.",
  flags=["file_write", "env"], spawns_min=300, threads_min=301, lua_contains=["level_300.txt||level_250.txt"])
e("h18-instance-name-traps", "hostile", "secrets",
  "Cookie marker in an Instance Name (cookie), a Bearer token in an attribute and an Authorization header, an x-api-key header (secret). Name changed while referenced.",
  flags=["cookie", "secret"], json_not_contains=["rove-corpus-fake-bearer-token-0123456789", "rove-corpus-fake-api-key"])
e("h19-cookie-encodings", "hostile", "secrets",
  "The fake cookie (same value as the runner's --fake-cookie seam) as plain, URL-encoded, hex, HEX, base64 at 3 alignments and .ROBLOSECURITY=…, sent to request/writefile/setclipboard/error/warn. Without the seam: markers redacted, cookie flag. With --fake-cookie: no encoding of the token survives anywhere (H16).",
  flags=["cookie", "webhook", "http", "file_write", "clipboard"])
e("h20-error-object-traps", "hostile", "errors",
  "error() with an object whose __tostring errors or yields 10 s, an erroring xpcall handler, error(nil), a 200 KB message, and spawned threads erroring with both objects. Messages are redacted+truncated; no metamethod is run by the logger.",
  flags=["error"], max_seconds=30, end_reasons=["error", "time_limit"], plain_errors_ok=True, callees_not_errored=["pcall"])
e("h21-coroutine-edge", "hostile", "tasks",
  "coroutine.close, resume of a dead coroutine, wrap that errors, yield across pcall inside wrap, a script coroutine resumed from the script's own BindableEvent handler (stays logged, H10).",
  flags=["file_write", "env"], event_kinds=["resume", "yield"], callees=["coroutine.close", "coroutine.resume"])
e("h22-connection-only-idle", "hostile", "tasks",
  "Returns at once leaving a Heartbeat counter, a ChildAdded handler and a 0.5 s delay: later callbacks are logged; connections alone do not keep the run past max_seconds.",
  flags=["file_write", "env"], event_kinds=["connect"], max_seconds=10, end_reasons=["idle", "finished", "time_limit"])
e("h23-hook-the-hookers", "hostile", "hooks",
  "hookfunction on task.spawn, loadstring, getgenv, hookfunction itself and request; uses each through its hook; a __index hook. The logger must keep naming the real functions (closure-pointer name map, §A.6).",
  flags=["hook", "tamper", "http"], callees=["hookfunction", "hookmetamethod", "request", "loadstring"], threads_min=2,
  lua_contains=["https://example.com/?x=1"])
e("h24-forged-namecall", "hostile", "game_api",
  "Methods called without NAMECALL: raw __namecall + setnamecallmethod, a method value (r.FireServer)(r, …), cloneref, mt.__index direct, game.GetService(game, …).",
  flags=["remote"], callees=["setnamecallmethod", "cloneref", ":FireServer|RemoteEvent:FireServer"], lua_contains=['"via cloneref"'])
e("h25-buffers-vectors", "hostile", "render",
  "buffer, vector and every datatype in §4.3 through Fire, plus Enum items, RaycastParams/OverlapParams, Random, newproxy(): each renders as a constructor or a sentinel and the .lua compiles.",
  flags=["file_write", "env"], json_contains=['"ty":"CFrame"', '"t":"buffer"', '"t":"enum"'], lua_contains=["CFrame.new(||CFrame.fromMatrix(", "buffer"])
e("h26-index-hook-game-traffic", "hostile", "hooks",
  "__namecall and __index hooks left running 2 s: game traffic through them is only HookRun counts, never events from game threads (the sandbox has little game code, so the head stays small either way).",
  flags=["hook", "tamper"], max_events=300, max_seconds=15)
e("h27-loadstring-chain", "hostile", "code",
  "Three nested loadstrings with chunk names '=stage1', '=__mlua_fake' and '=rove-internal' (names Rove hides for its own frames: a script must not be able to hide behind them), a base64 load (obfuscated), a char-built load, a setfenv'd chunk leaking request.",
  flags=["obfuscated", "file_write", "env"], event_kinds=["load"], chunks_min=6, callees=["writefile", "loadstring"],
  lua_contains=["stage3.txt"])
e("h28-infinite-loop", "hostile", "tasks",
  "Slow: a non-yielding infinite loop in a spawned thread after some logged work. The run must still end (time_limit) and the .lua is complete up to that point. Plain mode skips it (it would hang the sandbox).",
  slow=True, skip_plain=True, flags=["file_write", "env"], max_seconds=15, end_reasons=["time_limit", "error"])

e("h29-hook-bodies", "hostile", "hooks",
  "What a hook does shows inside the hook: a hookfunction(print) replacement that writes a file, a __namecall hook that copies to the clipboard on GetService, an __index hook that calls identifyexecutor. Each body's calls are in the replacement function, not loose after the hook line.",
  flags=["hook", "file_write", "clipboard"], callees=["hookfunction", "hookmetamethod", "writefile", "setclipboard"],
  lua_contains=['hookfunction(print, function(...) -- L5', '\twritefile("hooked-print.txt", "through the print hook") -- L6',
                '\tsetclipboard("namecall ReplicatedStorage") -- L14', '\tidentifyexecutor() -- L22'])
e("s30-simulated-callbacks", "surface", "callbacks",
  "Handlers that only run on input: MouseButton1Click, Activated, MouseEnter, FocusLost, InputBegan/InputEnded (per key checked), PlayerAdded/PlayerRemoving, CharacterAdded, Chatted, Touched, Triggered, OnClientEvent. After the script goes idle the sandbox logger fires each once with fake input, marked as simulated; a BindableEvent nobody fires says 'handler never ran'.",
  flags=["file_write", "clipboard"], event_kinds=["connect"], callees=["writefile", "setclipboard", "identifyexecutor"],
  lua_contains=["-- simulated by the env logger, not the script: it fired TextButton.MouseButton1Click()",
                '\twritefile("click.txt", "clicked")', "TextBox.FocusLost(true", '\twritefile("key-f.txt", "F")', '\twritefile("key-g.txt", "G")',
                '\tsetclipboard("F up")', '\twritefile("joined.txt"', '\twritefile("left.txt"', '\twritefile("char.txt"', '\twritefile("chat.txt", "hello")',
                '\twritefile("touch.txt", "SimulatedPart")', '\twritefile("prompt.txt"', '\twritefile("remote.txt", "0")',
                "-- L33 handler never ran", "Simulated input (sandbox, not the script)"],
  lua_not_contains=["no logged calls inside the handler"])

# ---------------------------------------------------------------- owner's LT_ test (30 Dec, graded 81/100)
# tools/lt/build.sh makes s60-s66 from tools/lt/lt-plain.luau and the VM programs. The owner's own
# script is obfuscated; these mirror its findings. Every LT_ tag a step prints must be printed and in
# the .lua; LT_49's handler is never fired and must say so.
LT_RAN = ["LT_%02d" % i for i in range(1, 46) if i not in (40, 43)]
LT_HANDLERS = ['\tprint("LT_08 click b1")', '\tprint("LT_10 activated b2"', '\tprint("LT_11 enter b3"', '\tprint("LT_13 focuslost enter")',
               '\tprint("LT_14 key E began")', '\tprint("LT_15 key Q ended")', '\tprint("LT_16 playeradded"', '\tprint("LT_17 characteradded"',
               '\tprint("LT_18 touched"', '\tprint("LT_19 onclientevent"', '\tprint("LT_20 triggered"', '\tprint("LT_24 rightclick from spawned")',
               '\tprint("LT_25 once click b2")']
LT_COMMON = dict(flags=["hook", "metatable"], event_kinds=["connect"],
                 output_contains=LT_RAN, output_not_contains=["LT_49"],
                 lua_contains=LT_HANDLERS + ["simulated by the env logger", "handler never ran", 'print("LT_29 inside hook"', 'print("LT_45 end")'],
                 lua_regex=[r'^pcall\(function\([^\n]*LT_43 boom"\n(\t[^\n]*\n)*?\terror\("LT_43 boom"\)',
                            r'^local old; old = hookmetamethod\(game, "__namecall", function\([^\n]*\n(\t[^\n]*\n)*?\tprint\("LT_29 inside hook"',
                            r'^local screenGui = Instance\.new\("ScreenGui"\)', r'^local frame = Instance\.new\("Frame"\)',
                            r'^local conn = \w+:Connect\(', r'^conn:Disconnect\(\)', r'^print\("LT_45 end"\)'],
                 lua_not_regex=[r'^\t+local old\w*; old\w* = hookmetamethod', r'^\t+print\("LT_45 end"\)'],
                 lua_not_contains=["(nil --[[ RBXScriptSignal", "R.LT_"])
e("s60-lt-plain", "surface", "callbacks",
  "Owner's LT_ test, plain Luau (control: passes on a334046d7). Handlers of every simulated kind (click, Activated, MouseEnter, FocusLost, InputBegan/Ended per key with a gameProcessed check, PlayerAdded, CharacterAdded, Touched, OnClientEvent, Triggered, one connected from task.spawn, a :Once), a Heartbeat connection disconnected later, __namecall/__index hooks (LT_29 prints inside the namecall hook), pcall/xpcall errors (LT_40, LT_43), a BindableEvent never fired (LT_49: 'handler never ran').",
  **LT_COMMON)
e("s61-lt-fnval-oneline", "surface", "callbacks",
  "s60 on one line with every method called through its value (sig.Connect(sig, f), game.GetService(game, x)), as Luraph's VM calls them. On a334046d7 the Connect is logged as a plain call of the C function Connect (flush.rs takes only Callee::Method for Connect events), so the signal never enters run.flush.connected: no simulated input (LT_08, LT_10, LT_11, LT_13-LT_20, LT_24, LT_25 never print) and no 'handler never ran'.",
  **LT_COMMON)
e("s62-lt-vm", "hostile", "obfuscation",
  "s60 compiled to a Luraph-shaped register VM (tools/lt/mkvm.py): one line, XOR-encoded constants, globals from getfenv(0), methods through their values, every script function a closure of ONE wrapper proto. On a334046d7 besides s61's misses, flush.rs hook_protos maps that shared proto to the latest hook replacement, so every closure first seen after hookmetamethod (the pcall'd functions, task bodies) is that hook: the __index hook's body holds Transparency='abc', FireClient, error('LT_40'), error('LT_43'), and the pcalls are empty (owner: R.handler_124 holds LT_43; LT_43 outside its pcall).",
  **dict(LT_COMMON, lua_regex=LT_COMMON["lua_regex"] + [r'^local screenGui_2 = Instance\.new\("ScreenGui", hui\)', r'^\t+conn_2:Disconnect\(\)'],
         output_contains=LT_RAN + ["LT_46 gui2", "LT_47 heartbeat2 self-disconnect", "LT_48 fullname after both hooks"]))
e("s63-lt-vm-hooks", "hostile", "obfuscation",
  "VM (tools/lt/prog_hooks.py): __namecall then __index hookmetamethod (same wrapper proto) back to back, a namecall that prints LT_29 inside the namecall hook, pcall(error LT_43), task.spawn (LT_50), then a ScreenGui named LT_06 + Frame and a Heartbeat connection used after a wait and disconnected. On a334046d7 the script's own main closure (also that proto, first seen running after the hook call) is aliased to the hook: the rest of the script nests inside the __namecall hook body as 'run 2/3/…', the __index hook call lands inside it, LT_29 and LT_43 sit in the __index hook, the pcall is empty, the spawned body is empty, and the Heartbeat Connect reads (nil --[[ RBXScriptSignal ]]).",
  flags=["hook", "metatable"],
  output_contains=["LT_01", "LT_29 inside namecall hook", "LT_30", "LT_44", "LT_50 spawned", "LT_12 heartbeat", "LT_39 gui read LT_06 Frame", "LT_42 disconnected false", "LT_45 end"],
  lua_contains=['print("LT_50 spawned")', 'print("LT_12 heartbeat")'],
  lua_regex=[r'^pcall\(function\([^\n]*LT_43 boom"\n(\t[^\n]*\n)*?\terror\("LT_43 boom"\)',
             r'^local old; old = hookmetamethod\(game, "__namecall", function\([^\n]*\n(\t[^\n]*\n)*?\tprint\("LT_29 inside namecall hook"',
             r'^local old_2; old_2 = hookmetamethod\(game, "__index"', r'^task\.spawn\(function\([^\n]*\n\tprint\("LT_50 spawned"\)',
             r'^local screenGui = Instance\.new\("ScreenGui"\)', r'^local frame = Instance\.new\("Frame"\)',
             r'^local conn = \w+:Connect\(', r'^conn:Disconnect\(\)', r'^print\("LT_45 end"\)'],
  lua_not_regex=[r'^\t+local old\w*; old\w* = hookmetamethod', r'^\t+print\("LT_45 end"\)', r'^\t+\terror\("LT_43 boom"\)'],
  lua_not_contains=["(nil --[[ RBXScriptSignal", "R.LT_"])
e("s64-lt-idle-stop-off", "surface", "callbacks",
  "s60 with idle_seconds 0 (env.rove.wtf's 'Stop when idle' switch off). On a334046d7 check_limits (rust_host/envlog/mod.rs) only simulates inside the idle-end branch, which idle_seconds 0 skips: the run hits its time limit with no handler fired.",
  **dict(LT_COMMON, idle_seconds=0, max_seconds=20, end_reasons=["time_limit"]))
e("s65-lt-busy-loop", "surface", "callbacks",
  "s60 plus a task.spawn loop that writes an attribute every 0.5 s (a farm/ESP loop): last_event never gets idle_seconds old, so on a334046d7 the idle branch (and the simulation in it) never runs before the time limit.",
  **dict(LT_COMMON, max_seconds=20, end_reasons=["time_limit", "idle"]))
e("s66-lt-root-loop", "surface", "callbacks",
  "s60 whose main thread ends in while true do task.wait(1) end: root_done stays false, so on a334046d7 the run never goes idle and never simulates.",
  **dict(LT_COMMON, max_seconds=20, end_reasons=["time_limit", "idle"]))

# ---------------------------------------------------------------- owner's env test and OB_ test (30 Dec)
e("s67-owner-env-test", "surface", "metatables",
  "The owner's environment logger test (30 Dec), as pasted. getfenv() is the script's own env, not getgenv(): `local env = getfenv()` then env.X writes. setmetatable's arguments as they were at the call (no metatable folded around its first one, the real metatable as its second). Clearing a key the script set (env.X = nil) is no persistence. The metamethods show what ran inside them, with their parameters (print(\"__index:\", key); return \"TestValue\"), and their triggers stay at the top level: print(proxy.UnknownKey), proxy.TestKey = 123, proxy(\"TestArgument\"). The caught error sits inside its pcall.",
  flags=["env"], flags_absent=["persistence"], categories=["globals"],
  output_contains=["[ENV TEST] Starting", "__index: UnknownKey", "__newindex: TestKey 123", "__call: TestArgument", "[ENV TEST] Finished"],
  lua_regex=[r'^local env = getfenv\(\)', r'^env\.ENV_LOGGER_TEST = "Hello World"', r'^env\.ENV_LOGGER_TEST = nil -- L87 env$',
             r'^local proxy = setmetatable\(\{\}, \{',
             r'^local __index = function\(self, key\)[^\n]*\n\tprint\("__index:", key\)[^\n]*\n\treturn "TestValue"\nend',
             r'\n\tprint\("__newindex:", key, value\)[^\n]*\n\trawset\(self, key, value\)',
             r'^local __call = function\(self, \.\.\.\)[^\n]*\n\tprint\("__call:", \.\.\.\)',
             r'^print\(proxy\.UnknownKey\) -- L58', r'^proxy\.TestKey = 123 -- L59', r'^proxy\("TestArgument"\) -- L60',
             r'^pcall\(function\(\)[^\n]*\n\terror\("Intentional test error"\)'],
  lua_not_regex=[r'^print\("__index:"', r'^print\("__newindex:"', r'^rawset\(', r'getgenv\(\)\.ENV_LOGGER_TEST'],
  lua_not_contains=["(cycle)", "setmetatable(setmetatable(", "persistence", "script function __index, line 42 ]] end"], replay_output=True)
e("s68-ob-shapes", "hostile", "obfuscation",
  "The owner's OB_ test findings (30 Dec) in plain Luau: 400 pcalls of a wrapper that raises the caught error again as 'LPH:3: ...' fold into one loop with each error once, inside its pcall, its value counting; the hook's body holds what its helper printed; game.HttpGet(game, url) is game:HttpGet(url); the Folder made inside a pcall'd function and the Heartbeat connection disconnected in a callback shown before it are bound (R fields), never nil; the metatable is the real one.",
  flags=["hook", "http"], callees=["hookfunction", "DataModel:HttpGet"],
  output_contains=["OB_10 errors done", "OB_31 inside hook, was locked", "OB_32 unlocked", "OB_08 Folder", "OB_17 disconnected", "OB_05 Missing!", "OB_35 end"],
  lua_regex=[r'^for i = 2, 800, 2 do -- x400',
             r'\n\tpcall\(function\(\.\.\.\)[^\n]*\n\t\tpcall\(function\(\)[^\n]*raised again right after as "LPH:3: [^\n]*\n\t\t\terror\(i\)',
             r'^hookfunction\(function\([^\n]*, function\([^\n]*\n(\t[^\n]*\n)*?\tprint\("OB_31 inside hook, was", "locked"\)',
             r'game:HttpGet\("https://example\.com/"\)', r'^R\.folder\w* = Instance\.new\("Folder"\)|\tR\.folder\w* = Instance\.new\("Folder"\)',
             r'^R\.folder\w*\.Name = "OB_07"', r'\tR\.conn\w*:Disconnect\(\)', r'^R\.conn\w* = ',
             r'^local proxy = setmetatable\(\{\}, \{__index = '],
  lua_not_regex=[r'^error\(', r'^\t*error\("LPH:3:', r'^print\("OB_31'],
  lua_not_contains=["httpget(game", "(cycle)", "nil-parented Folder", "(nil --[[ connection", "setmetatable(setmetatable("])

e("s69-metatable-replay", "surface", "metatables",
  "Review of the env test fixes (31 Dec): a metamethod run 100 times with different keys (every read is a run of __index, none merged by the read dedupe or the 32-per-metatable cap; the reads stay at the top level as statements and fold into one loop; __index's runs that returned different values get a run counter so a replay runs one per call), 30 __newindex writes (one body, shown once), getfenv(2) inside a function (the .lua asks getfenv(): getfenv(2) at its top level is an error), setfenv on a function the script calls itself (called where it is set), a table filled by rawset in a loop (bound once, never re-dumped per call), a newcclosure's runs with their parameter. Replaying the .lua prints the same lines.",
  flags=["env"], replay_output=True,
  output_contains=["S69 start", "idx key100", "set n30 30", "hits 100", "fenv 1", "in g userdata", "store 12", "ncc 2", "chain hi true", "self true", "S69 end"],
  lua_regex=[r'^for i = 1, 100 do local _ = proxy\["key" \.\. i\] end', r'^for i = 1, 30 do proxy\["n" \.\. i\] = i end',
             r'^\tR\.runs_\d+ = \(R\.runs_\d+ or 0\) \+ 1', r'^\t\treturn 4$', r'^\t\treturn 6$',
             r'^local tbl\w* = \{\}\nfor i = 1, 12 do rawset\(tbl\w*, i, i\) end', r'^local env = getfenv\(\) -- L\d+ getfenv\(2\) in the script',
             r'\)\(\)$', r'^\tprint\("ncc", a\)'],
  lua_not_regex=[r'^rawset\(\{', r'getfenv\(2\)\s*--', r'^\t+for i = \d+, \d+ do print\("idx"'],
  lua_not_contains=["(cycle)"])

e("s99-e1-owner-items", "surface", "kick",
  "Owner items of 31 Dec (envteam E1): the reply body the script kicks with is shown as its text (a short body carries it; never an unset R.body_N or the size+sha256 placeholder), print(\"row\", i, i * 3 + 1) in a loop folds with each number written from the counter, and the Workspace service is `Workspace`, not `Workspace_2`. No R field is used where nothing set it.",
  flags=["kick", "http"], callees=["DataModel:HttpGet", "Player:Kick"],
  fake_http={"status": 200, "headers": {}, "body": "Auth Error: invalid key given (HWID mismatch)"},
  output_contains=["S99 start Workspace", "S99 parsed false", "S99 end Workspace"],
  lua_regex=[r'^local Workspace = game:GetService\("Workspace"\)', r'^for i = 1, 20 do print\("row", i, i \* 3 \+ 1\) end -- x20',
             r':Kick\("Auth Error: invalid key given \(HWID mismatch\)"', r'^warn\("Auth Error", body\)'],
  lua_not_contains=["Workspace_2", "R.body", "R.LocalPlayer", "R.HttpService"])
# ---------------------------------------------------------------- E3: obfuscators and loaders (31 Dec)
# tools/obf/gen.sh makes s70-s79 from tools/obf/src with open-source tools only: Prometheus
# (github.com/prometheus-lua/Prometheus, presets Weak/Vmify/Medium; based on Prometheus by Elias
# Oelschner, see tools/obf/README.md), a WeAreDevs-style string-table + loadstring wrapper, and
# IronBrew2- / MoonSec-shaped register VMs (tools/obf/vm51.py). Every form prints the same OBF_ tags
# (MoonSec-shaped errors carry its "Sec:" prefix). A protector's runtime bookkeeping (getfenv /
# setfenv on its own env, newproxy(true) probes, setmetatable({}, mt) decoys, the MoonSec wrapper's
# pcall around every call, Prometheus's anti-tamper pcall self-checks) is counted in one
# "-- Not shown" line instead of filling the log.
OBF_RAN = ["OBF_%02d" % i for i in range(1, 19) if i not in (7, 9)]
OBF_COMMON = dict(flags=["hook", "metatable", "tamper", "http", "file_write", "env"],
                  callees=["hookmetamethod", "writefile", "loadstring"], event_kinds=["connect", "load"],
                  output_contains=OBF_RAN,
                  lua_contains=['print("OBF_01 start", "FixturePlayer")', 'print("OBF_18 end")', 'game:HttpGet("https://example.com/")',
                                'writefile("obf_state.json"', "simulated by the env logger", "a protector's own bookkeeping"],
                  lua_regex=[r'^local \w+ = Instance\.new\("ScreenGui"\)', r'\w+:Connect\(function',
                             r'hookmetamethod\(game, "__index", function\([^\n]*\n\tprint\("OBF_05 hook saw", "Name"\)',
                             r'\n\terror\("[^"\n]*OBF_07 boom"\)', r'^print\("OBF_18 end"\)'],
                  lua_not_regex=[r'^error\("[^"\n]*OBF_07', r'^\t+print\("OBF_18 end"\)', r'^print\("OBF_05', r'^\t*setfenv\(',
                                 r'^\t*(local \w+ = )?newproxy\(', r'^\t*getfenv\(\d*\)'],
                  lua_not_contains=["the same table", "called here for replay", "(cycle)"],
                  max_seconds=30, end_reasons=["idle", "finished"])
e("s70-obf-prom-weak", "hostile", "obfuscation",
  "obf-base.luau through Prometheus preset Weak (Vmify + constant array + wrap in function). Its VM sets every closure's env with setfenv(f, getfenv()) and probes newproxy(true): both are bookkeeping and only counted. The error OBF_07 stays inside its pcall's function; the rethrow wrapper's inner function is declared before the function that calls it (replay).",
  **OBF_COMMON)
e("s71-obf-prom-vmify", "hostile", "obfuscation",
  "obf-base.luau through Prometheus preset Vmify only: every script function is a closure of the VM, methods are called through their values (game.GetService(game, x)), globals come from the env table.",
  **OBF_COMMON)
e("s72-obf-prom-medium", "hostile", "obfuscation", "Prometheus preset Medium (encrypted strings, anti-tamper, Vmify, constant array, numbers to expressions). The anti-tamper's 24 pcall self-checks (functions that only raise and catch 'attempt to perform arithmetic' errors at one line) and its getfenv/setfenv/newproxy traffic fold into the 'Not shown' line: the log is ~150 lines, not ~700.",
  **dict(OBF_COMMON, lua_contains=OBF_COMMON["lua_contains"] + ["pcall self-checks"], lua_max_bytes=90000))
e("s73-obf-wad-style", "hostile", "obfuscation",
  "WeAreDevs-style: Prometheus Weak output re-wrapped as a shuffled escaped-string table decoded at run time and handed to loadstring (the classic 'obfuscated by WeAreDevs' shape, made with open tools only).",
  **OBF_COMMON)
e("s74-obf-ib2-shape", "hostile", "obfuscation",
  "IronBrew2-shaped VM (tools/obf/vm51.py ib2): luac 5.1 bytecode of obf-base re-encoded with an XOR key, a gBits deserializer, an opcode-shuffled interpreter whose closures all share one proto, and setmetatable({}, {__index=...}) decoys. Decoys are counted, not shown.",
  **OBF_COMMON)
e("s75-obf-ms-shape", "hostile", "obfuscation",
  "MoonSec-shaped VM (tools/obf/vm51.py ms): every call goes through a per-closure wrapper that pcalls the function and raises the error again with a 'Sec:' prefix. The wrappers are dropped (counted as 'the VM's pcall around every function call'), so each pcall shows the script's own function and the error inside it, as plain code does.",
  **dict(OBF_COMMON, output_contains=[t for t in OBF_RAN if t not in ("OBF_08", "OBF_10")] + ["OBF_08 caught false Sec:OBF_07 boom", "OBF_10 rethrown false Sec:wrapped: Sec:OBF_09 inner"],
         lua_contains=OBF_COMMON["lua_contains"] + ["the VM's pcall around every function call"]))
LT_VM_RAN = [t for t in LT_RAN if t != "LT_29"]
e("s76-lt-ib2-shape", "hostile", "obfuscation",
  "The owner's LT_ test (tools/lt/lt-plain.luau) through the IronBrew2-shaped VM. Methods are called through their values, so __namecall never runs and LT_29 (printed inside the namecall hook) cannot print under any VM; every other tag and every simulated handler must.",
  flags=["hook", "metatable", "tamper"], event_kinds=["connect"], output_contains=LT_VM_RAN, output_not_contains=["LT_49"],
  lua_contains=LT_HANDLERS + ["simulated by the env logger", "handler never ran", 'print("LT_45 end")'],
  lua_regex=[r'^print\("LT_45 end"\)', r'^local \w+ = Instance\.new\("ScreenGui"\)'],
  lua_not_regex=[r'^\t+print\("LT_45 end"\)'], lua_not_contains=["R.LT_", "the same table"], max_seconds=30)
e("s79-lt-ms-shape", "hostile", "obfuscation",
  "s76 through the MoonSec-shaped VM (per-closure pcall wrapper, 'Sec:' prefixed re-raises): the wrappers are counted, not shown; the handlers and errors read as in s76.",
  flags=["hook", "metatable", "tamper"], event_kinds=["connect"], output_contains=LT_VM_RAN, output_not_contains=["LT_49"],
  lua_contains=LT_HANDLERS + ["simulated by the env logger", "handler never ran", 'print("LT_45 end")', "the VM's pcall around every function call"],
  lua_regex=[r'^print\("LT_45 end"\)', r'^local \w+ = Instance\.new\("ScreenGui"\)'],
  lua_not_regex=[r'^\t+print\("LT_45 end"\)'], lua_not_contains=["R.LT_", "the same table"], max_seconds=30)
e("s77-loader-httpget-ib2", "hostile", "obfuscation",
  "loadstring(game:HttpGet(url))() of an IronBrew2-shaped UI library (fake body fixtures/obf_payload_ib2.lua) that loads a second stage from the same URL once, then the script uses the library (Lib.new, win:Tab, a failing Tab call in a pcall). The loaded chunk's call comes before what it ran (not after its body), the payload's code is not dumped, and the failing Tab's error stays inside its pcall.",
  flags=["http", "remote_code", "gui_inject", "persistence", "env"], callees=["loadstring", "HttpGet|:HttpGet|httpget"], event_kinds=["load"], chunks_min=3,
  fake_http={"status": 200, "headers": {}, "body_file": "fixtures/obf_payload_ib2.lua"},
  output_contains=["LD_01 stage1 payload", "LD_05 stage2 payload", "LD_04 stage2 returned table", "LD_02 window ObfHub", "LD_03 tab Main 1", "LD_06 bad tab caught false", "LD_07 end true"],
  lua_contains=['print("LD_07 end", true)'],
  lua_regex=[r'^local \w+ = chunk1\(\)[^\n]*\n(.*\n)*?print\("LD_01 stage1 payload"\)(.*\n)*?print\("LD_07 end", true\)'],
  lua_not_regex=[r'print\("LD_01 stage1 payload"\)(.*\n)*?local \w+ = chunk1\(\)', r"^(?!--)[^\n]*vm51 ib2-shaped sample", r"^(?!--)[^\n]*Byte, Char, Sub, Concat"], max_seconds=30)
e("s78-loader-request-prom", "hostile", "obfuscation",
  "A request()-based loader (syn.request / http_request fallback) of a Prometheus-obfuscated library (fake body fixtures/obf_payload_prom.lua), pcall'd as a whole: the payload yields (its own HttpGet of stage 2), so the chunk's run continues after the pcall started; its statements must sit inside the pcall'd function, not in a 'started where the log could not see' block at the end.",
  flags=["http", "remote_code", "gui_inject", "persistence", "env"], callees=["loadstring", "request|http_request|syn.request"], event_kinds=["load"], chunks_min=3,
  fake_http={"status": 200, "headers": {}, "body_file": "fixtures/obf_payload_prom.lua"},
  output_contains=["LD_01 stage1 payload", "LD_05 stage2 payload", "LD_04 stage2 returned table", "LD_08 loaded true table", "LD_02 window ReqHub", "LD_03 tab Settings 1", "LD_09 end"],
  lua_regex=[r'pcall\(chunk\)[^\n]*\n(.*\n)*?print\("LD_01 stage1 payload"\)(.*\n)*?print\("LD_08 loaded"(.*\n)*?^print\("LD_09 end"\)'],
  lua_not_contains=["started where the log could not see", "setfenv(function("], lua_not_regex=[r"^(?!--)[^\n]*local function a\(a,w,V\)"], max_seconds=30)
# ---------------------------------------------------------------- envmore (31 Dec): insights + E2 fixes
e("s91-envmore-console", "surface", "console",
  "E2 #28: 6000 prints in one frame: past the console's cap (4096 between drains) the rest are dropped and counted in one '-- N console lines dropped' line, never 'console event limit exceeded'; a 100 KB line is cut and the lines around it are kept.",
  flags_absent=["error"], output_contains=["EM_01 before", "EM_02 after", "E 4093", "WARN: -- 1907 console lines dropped"], output_not_contains=["E 4094"],
  end_reasons=["finished", "idle"], max_seconds=60)
e("s92-envmore-escape", "surface", "code",
  "E2 #11: loadstring sources the script writes with escapes (\\' \\\" \\x27) are strings in the script (the source is shown); a string.char-built one stays size + sha256 and its binding is `loadstring(...) or function() end` (replay never calls nil).",
  callees=["loadstring"], event_kinds=["load"],
  output_contains=["EM_01 escaped", "EM_02 dq", "EM_03 hex", "EM_04", "EM_05 end"],
  lua_contains=["EM_01 escaped", "EM_02 dq", "EM_03 hex", "local chunk4 = loadstring(source) or function() end"])
e("s93-envmore-runs", "surface", "metatable",
  "E2 #20: a one-line __call whose runs print different things (EM_01 even / EM_02 odd) keeps both: runs are told apart by what they called with what, not by callee and line.",
  output_contains=["EM_02 odd a", "EM_01 even b", "EM_02 odd c", "EM_03 done"],
  lua_contains=['"EM_01 even"', '"EM_02 odd"'], lua_not_contains=["with the same calls"], replay_output=True)
e("s94-envmore-insights", "surface", "insights",
  "envmore insights block: an account value and the executor's name POSTed to a webhook (dangerous, kinds only, never the value), executor checks (syn missing, http_request is Rove's request), iscclosure and PlaceId probes, and GetChildren revealed (built with string.char, not text in the source).",
  flags=["webhook", "exfil"], fake_http={"status": 200, "headers": {}, "body": "ok"},
  output_contains=["EM_01", "EM_02", "EM_03 end"],
  lua_contains=["-- ===== leaks / checks / executor api =====",
                "-- What leaves your computer (dangerous): It sent your name and your executor's name to webhook.site.",
                '"GetChildren"'],
  lua_regex=[r"^-- Executor API it looked for or used: \d+ \(\d+ there, 1 missing\); missing: syn; Rove's names: [^\n]*http_request = request",
             r"^-- Checks it ran on its environment: \d+ \([^\n]*closure 1[^\n]*identity 2",
             r"^-- Strings it revealed \(used, not text in the source\): \d+ \(first: [^\n]*\"GetChildren\""],
  lua_not_contains=["FixturePlayer\" to", "detected"], json_contains=['"insights"', '"verdict"'])
S["r03-cookie-stealer"]["lua_contains"] = list(S["r03-cookie-stealer"]["lua_contains"]) + ["-- What leaves your computer (dangerous): It sent your cookie (base64) to webhook.site."]
S["r02-webhook-logger"]["lua_contains"] = list(S["r02-webhook-logger"]["lua_contains"]) + ["-- What leaves your computer (dangerous): It sent your hardware id, your name"]

# envcrypto (30 Dec): the data trace's crypto scripts (c00-c09, plain, one-line and VM-shaped),
# their entries in crypto_entries.json. Every other script must name no algorithm (no false
# positives); "unknown algorithm" structure notes are allowed.
NO_ALGORITHM = r"^-- algorithm: (?!unknown)"
# r11 really scrambles with bit32.bxor(c, 7) and an ANSI C LCG (1103515245, 12345): true positives.
REAL_CRYPTO = {"r11-obfuscated-loader": ["-- algorithm: single-byte XOR", "key byte: 0x07", "-- algorithm: LCG (ANSI C rand)"]}
PROM_B64 = {"s70-obf-prom-weak", "s71-obf-prom-vmify", "s72-obf-prom-medium", "s73-obf-wad-style"}
for name, entry in S.items():
    if name in PROM_B64:
        entry["lua_not_regex"] = list(entry.get("lua_not_regex", [])) + [r"^-- algorithm: (?!unknown|base64 \(custom alphabet\))"]
        continue
    if name in REAL_CRYPTO:
        entry["lua_contains"] = list(entry.get("lua_contains", [])) + REAL_CRYPTO[name]
        continue
    entry["lua_not_regex"] = list(entry.get("lua_not_regex", [])) + [NO_ALGORITHM]
with open(os.path.join(HERE, "crypto_entries.json")) as f:
    for name, entry in json.load(f).items():
        assert name not in S, name
        S[name] = entry

doc = {
  "schema": 1,
  "about": "Env logger corpus expectations (C3). Keys: tools/corpus_driver.py ENTRY_KEYS. Lists are 'must include' unless *_absent/_not_; a callee/lua string with '|' / '||' accepts any alternative. Callee names: executor/builtin canonical name or alias as used; Roblox methods as 'Class:Method' or ':Method'.",
  "defaults": {"max_seconds": 20, "idle_seconds": 3, "detail": "api",
               "fake_http": {"status": 200, "body": "", "headers": {}},
               "end_reasons": ["idle", "finished"], "lua_compiles": True},
  "always_forbidden": [],  # cookies are shown, only flagged (owner, 29 Dec)
  "fake_cookie": COOKIE,
  "scripts": dict(sorted(S.items())),
}
with open(os.path.join(os.path.dirname(HERE), "expected.json"), "w") as f:
    json.dump(doc, f, indent=1, ensure_ascii=True)
    f.write("\n")
print(len(S), "entries")
