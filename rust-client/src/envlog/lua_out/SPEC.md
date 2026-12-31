# `.lua` reconstruction: output spec

The authority is this file together with `~/relcheck/envlog/DESIGN.md` §13.
The renderer is `lua_out/` (pure: events in, Luau text out). Every output
compiles with the engine's Luau compiler (`check.rs`); the tests compile every
golden, every fuzz case and every edge case, with and without the guard line.

## 1. Layout

```
-- Rove env log: <script>, <sandbox|live game>, <place, "real internet" or "offline, network off (answered N)">, <date UTC>
do return end -- Rove: this file is a log; delete this line to run it      (option guard, on by default)
-- Script <name>: <size>, sha256 <12 hex>. <N> events, <T> threads, <duration>, <state>.[ Account: <display>.]
-- Flags: !! cookie x2 (Touched your cookie), !! webhook x1 (…), http x3     (severity order; "none" if none)
-- Read it top to bottom: …                                                (one-line legend)
local R = {} -- …                                                          (only when something lives in R)

<body: the script's root thread, in order, with thread bodies nested>

-- ===== cut: <reason> at seq N (kept K of T events) =====                  (event-cap cut, if any)
-- Most frequent after the cut: …
-- Counted after the cut: …
-- Flagged events after the cut (n), in order:
<flagged events, flat, each with "thread N">

-- ===== .lua cut: 20,000 statements or 4.0 MB reached at seq N; … =====   (renderer cap, if hit)

-- ===== summary =====
-- Threads: …  /  Your hook #… ran …  /  Quiet calls …  /  Busiest lines …
-- End of log: <reason> after <duration>.
```

`line_map` holds `(line, seq)` for the first line of every statement
(1-based lines of the whole file, guard included).

## 2. Statements

One statement per shown event, in seq order within its thread. Every
statement ends with a comment: `-- L<line>` (`chunk <n> L<line>` for code
from a loaded chunk), then the flags (`!! webhook` for severe ones, plain
words for the rest), then details joined by `; ` (remote class, `through your
__namecall hook`, HTTP method/URL/sandbox outcome/reply size + sha256, file
op/size/sha256, teleport target, `waited 1.2 s`, `!! errored: …`, the
event's note, `--> <result summary>` for results not bound to a local).

| Event | Luau |
|---|---|
| Call (method) | `obj:Method(args)`; `obj["odd name"](obj, args)` |
| Call (executor / builtin) | the name the script used (`syn.request`, `replaceclosure`); `getgenv()["odd"](…)` |
| Call (game function) | `R.<name>(args) -- game function <name> from <script>:<line>` |
| Call (script / unknown function) | its local if bound (`chunk1()`), else `R.<name>(args)` |
| NewIndex | `target.Key = value -- <class>; was <old>` |
| Index | bound: `local LocalPlayer = Players.LocalPlayer`; otherwise a read comment |
| GlobalWrite / EnvWrite | `name = v` / `getgenv().Key = v` (`getrenv()`, `_G`, `shared`, `getrawmetatable(x)`) |
| GlobalRead / ImportRead / EnvRead | `-- L1 reads global syn --> nil` (reads mode, §5) |
| Iterate | `for _ in pairs(getgenv()) do end -- iterates N entries` |
| Spawn | `task.spawn(function(<params>) … end, args)`, `task.defer`, `task.delay(d, …)`, `spawn`, `delay`, `coroutine.create`, `coroutine.wrap`; actor / callback / root threads as `do … end` |
| Connect | `local heartbeatConn = RunService.Heartbeat:Connect(function(dt) … end)`; `:Once`, `:ConnectParallel`; callback members as `obj.OnClientInvoke = function(…) … end` |
| Resume / Yield | `coroutine.resume(co, args)` (a wrapped coroutine: `wrapped(args)`); `coroutine.yield(values)` |
| Load | merged into its loadstring/require call as `chunk N: <size> sha256:… from <origin>`; alone, a comment |
| Error / ThreadEnd / HookRun | comments: `!! error (uncaught, the thread stopped): …`, `thread 3 returned …`, `your hook #12 (FireServer) ran 120 times from game code, …` |
| Repeat | literal-argument call: `for _ = 1, N do <stmt> end -- xN, L<line>`; otherwise `<stmt> -- xN (args varied; last shown)` / `(last value shown)` |

The Call that a Spawn, Connect or Load event describes (same thread, adjacent,
same line) is folded into it: it is not shown twice, and its results name the
thread / connection / chunk.

Identical simple statements in a row (no binding, no body) collapse into
`for _ = 1, N do <stmt> end -- xN, <first comment>`.

A pure getter (`GetService`, `FindFirstChild`, `WaitForChild`, …) whose
result is already bound shows as `-- L5 again: game:GetService("Players")`.

A statement that would start with `(` (a value that is not a name, such as
`(nil --[[ … ]]):Kick()`) is written `do (…):Kick() end`, since on a new
line it could otherwise continue the previous call.

## 3. Values

| Value | Luau |
|---|---|
| nil, booleans | as is |
| numbers | shortest round-trip form; `0/0`, `math.huge`, `-math.huge`, `-0`; datatype components prefer the shortest f32 form |
| strings | double-quoted; `\" \\ \n \r \t` escaped; other controls `\xHH`; bidi, zero-width, LS/PS, BOM, C1 as `\u{…}`; `bin` strings decoded and written byte by byte; a cut string ends with `--[[ cut: 2.1 KB in all, sha256:… ]]`; a tainted one with `--[[ from the body of <url> ]]` |
| tables | constructors, identifier keys bare, others `[k] =`; `--[[ +N more ]]`; `setmetatable({…}, mt)` when the metatable was logged; a bound table is its local |
| Instances | the chain from `game`: `game:GetService("X")`, `.Name` / `["odd"]`, `:FindFirstChild`, `:WaitForChild(name[, timeout])`, `:FindFirstChildOfClass`, `:FindFirstAncestor`, `:GetChildren()[i]`; a nil-parented root is `(nil --[[ nil-parented … ]])`; the longest bound prefix is replaced by its local |
| functions | the body, when the function's runs are shown here; else a stub `function(<params>) --[[ script function name, line 12 ]] end`; executor and builtin functions by name |
| datatypes | constructors (`Vector3.new`, `CFrame.new` with 12 numbers, `Color3.new`, `UDim2.new`, `TweenInfo.new(…, Enum.EasingStyle.X, …)`, `NumberSequence.new({…})`, `Font.new(family, Enum.FontWeight.X, Enum.FontStyle.Y)`, `RaycastParams` as an inline builder, …); anything else `(nil --[[ Type: text ]])` |
| Enum | `Enum.KeyCode.E` (odd names indexed) |
| Signal | `owner.Event` |
| connection, thread, userdata | their local, else `(nil --[[ connection #12 ]])` |
| Code | a `local source = "<rove:code 11.2 KB sha256:… from https://…>"` binding (not dumped) |
| Body | its local if bound (`local body = game:HttpGet(url)`), else `"<rove:body 412 B sha256:…>"` |
| Budget / Unpinned / Ref | `"<rove:more>"` / `"<rove:<type>>"` / the table's local or a cycle comment |

## 4. Names and budgets

Locals are named from what they hold: services and instances by their name,
results by the call (`body`, `response`, `chunk1`, `genv`, `original`,
`connections`, …), connections `<event>Conn`, coroutines `co` / `wrapped`.
Names are sanitised to identifiers (camel-cased words, ≤32 chars, a leading
`_` before a digit, `_` after a keyword) and unique in the whole file
(`Players_2`), never a Luau keyword, a Luau/Roblox global, an executor name,
a global or parameter name the script uses, `R` or `_`.

A value gets a local only when a later statement uses it (in its scope).
Repeated values reuse it: an instance used twice is bound at its first use
(`local Buy = game:GetService("ReplicatedStorage").Remotes.Buy`), and a
service that starts two or more paths gets its own local
(`local ReplicatedStorage = game:GetService("ReplicatedStorage")`). Past **150 locals per function**, or when a nested
function would capture more than **180 upvalues**, or when a non-derivable
value (connection, thread, userdata) is used outside the block that bound
it, the value goes through `R` (`R.remote_12 = …`, later `R.remote_12`).
Values that can be re-derived (instances, tables, functions) are written out
again instead. Bodies nested deeper than **100** are shown flat with
`-- <how> (nested deeper than 100: shown flat)`. Calls show at most 32
arguments (`--[[ +N more arguments ]]`).

## 5. Options

- `reads`: `First` (default) shows the first read of each global, import,
  env key and property as a comment (standard globals and executor names
  only when they read nil, i.e. probes); `All` shows every read; `None` none.
  Reads whose value a later statement uses become `local` bindings in every
  mode.
- `max_statements` (20,000) / `max_bytes` (4 MiB): past either, the rest is
  skipped, every open block is closed, and the `.lua cut` marker says the
  seq it stopped at (`complete = false`, `cut_at_seq`).
- `guard` (default on): line 2 is `do return end -- …`, so running the
  download does nothing. The file still compiles either way.
- `date_utc`: written as given; empty uses the run's start time.

## 6. Comments and safety

Single-line comments never hold CR or LF (written `\n`) or controls
(written `?`). Inline comments are `--[=[ … ]=]` with a level above any
closing bracket in the text, always padded with spaces. Nothing from the log
reaches the code except through `lua_string`, `member`, sanitised names or
those comments, so no string can end a comment or a string early.
Remote code and bodies are never dumped (size + sha256 + URL); redacted
values arrive already as `<rove:redacted cookie>` and are kept that way.

## 7. Self-check

The renderer compiles its own output. If Luau rejects it (never on the
corpus), the top-level statement holding the error line becomes
`-- rove: could not render (seq N)` and the output is checked again; as a
last resort every binding goes through `R`, and past that the file is the
header and a note. `fallback_used` tells.

## 8. Worked examples

The six goldens in `golden/` are the worked examples, built by the tests in
`tests.rs` (`example_*`):

1. `1-buy-remote.lua`: services, a remote fired with arguments, a Discord
   webhook, a file write, a spawned thread, `loadstring(game:HttpGet(url))()`.
2. `2-cookie-logger.lua`: a cookie file read, a redacted Cookie header,
   base64 exfil to a webhook, the clipboard.
3. `3-hooks.lua`: `hookmetamethod(game, "__namecall", …)`, `replaceclosure`
   on Kick, a FireServer through the script's own hook, game-code hook runs.
4. `4-threads.lua`: a Heartbeat handler with three runs (shown once, then
   "ran 2 more times with the same calls"), a coroutine resumed twice, a
   delayed task that errors, a Disconnect.
5. `5-persistence.lua`: a `getgenv()` guard, an autoexec file,
   `queue_on_teleport`, a teleport.
6. `6-spam-cut.lua`: a remote fired 5,000 times (`for` loop), an ESP
   property loop (`x3600 (last value shown)`), identical prints collapsed, the
   event cap with a flagged write after it.

Example 1, in full:

```lua
-- Rove env log: buy.lua, sandbox, offline sandbox, network off (answered 200), 2026-12-29 05:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script buy.lua: 2.0 KB, sha256 ab12cd34ef56. 16 events, 2 threads, 3.2 s, ended: script finished.
-- Flags: !! webhook x1 (Discord webhook), !! remote code x1 (Runs remote code), !! file write x1 (Writes files), remote x3 (Fires remotes)
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.

local Players = game:GetService("Players") -- L1
local LocalPlayer = Players.LocalPlayer -- L2
-- L3 identity reads Players.LocalPlayer.Name --> "Builderman"
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Buy = ReplicatedStorage.Remotes.Buy -- RemoteEvent
Buy:FireServer("Sword", 1) -- L5 remote; RemoteEvent; sandbox: not sent
Buy:FireServer("Shield", 2) -- L5 remote; RemoteEvent; sandbox: not sent
request({Url = "https://discord.com/api/webhooks/123/abc", Method = "POST", Body = "<rove:body 412 B sha256:9f86d081884c>"}) -- L8 !! webhook, http; POST https://discord.com/api/webhooks/123/abc, sandbox: not sent, answered 200, reply 0 B; --> table (2 entries)
writefile("config.json", "{\"autoBuy\":true,\"items\":[" --[[ cut: 2.1 KB in all, sha256:77aa88bb99cc ]]) -- L9 !! file write
task.spawn(function() -- L42 thread 2
	task.wait(1) -- L43 --> 1; waited 1.0 s
	Buy:FireServer("Potion", 3) -- L44 remote; RemoteEvent
end)
local body = game:HttpGet("https://raw.githubusercontent.com/x/hub/main/loader.lua") -- L50 http
local chunk1 = loadstring(body) -- L50 !! remote code; chunk 1: 11.2 KB sha256:ab12cd34ef56 from https://raw.githubusercontent.com/x/hub/main/loader.lua
chunk1() -- L50
print("hub loaded") -- chunk 1 L3

-- ===== summary =====
-- Threads: 1 besides the script's own (1 task.spawn)
-- End of log: script finished after 3.2 s.
```
