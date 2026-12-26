// Luau for the input helpers. Each helper is one /execute run in one client.
//
// What Rove's engine does with it (checked on rove's origin/main and in a
// real game, place 1818 Crossroads, through a local rove-web):
// - VirtualInputManager:SendKeyEvent reaches UserInputService,
//   ContextActionService, InputActions (CharacterContext.MoveAction reads
//   (0, 1) while W is down) and Rove's character controller: holding W
//   walks relative to the camera (16 studs a second at WalkSpeed 16) and
//   Space jumps.
// - Places where the server simulates characters (Workspace.AuthorityMode =
//   Server; Crossroads is one) take the character's movement from the
//   client's input frames. Rove sends those without the camera (its
//   rust-client/src/live_session.rs: the server-side camera handshake isn't
//   known yet), and some servers then can't turn MoveAction into a
//   direction: the character walks on the client and is moved back about
//   0.3 s later, and HumanoidRootPart.CFrame turns and Humanoid:MoveTo are
//   undone the same way. Jumps (JumpAction) work on every server. So move
//   and walkTo wait a moment after walking (`settle`) and say whether the
//   server kept it (`pulled_back`).
// - Camera.CFrame set from a script sticks (the camera is local), so
//   turning the camera turns what W means.
// - Humanoid:MoveTo walks; MoveToFinished(true) only fires for goals near
//   floor height, so arrival is also judged by the distance on the ground.
// - VirtualInputManager mouse and touch events reach UserInputService
//   (InputBegan/Ended, TouchTap) but no GUI button: Rove doesn't hit-test
//   them against the GUI. A click on a button therefore also fires the
//   button's own signals with firesignal (InputBegan, MouseButton1Down,
//   InputEnded, MouseButton1Up, MouseButton1Click, Activated), which runs
//   the game's handlers the way a real click does.
import { luauString } from "./luau.js";

const PRELUDE = String.raw`
local HttpService = game:GetService("HttpService")
local Players = game:GetService("Players")
local GuiService = game:GetService("GuiService")
local UIS = game:GetService("UserInputService")
local VIM = game:GetService("VirtualInputManager")
local LP = Players.LocalPlayer
local function v3(v) return { v.X, v.Y, v.Z } end
local function flat(a, b) return Vector3.new(a.X - b.X, 0, a.Z - b.Z).Magnitude end
local function done(t) return HttpService:JSONEncode(t) end
-- Waits ARGS.settle seconds (at least a frame): in places where the server
-- simulates characters (Workspace.AuthorityMode = Server) a move it didn't
-- take comes back as a correction a few hundred ms later.
local function settle()
  local s = tonumber(ARGS.settle) or 0
  if s <= 0 then task.wait() return end
  local t = os.clock()
  repeat task.wait(0.05) until os.clock() - t >= s
end
local function body()
  local deadline = os.clock() + 10
  repeat
    local ch = LP and LP.Character
    local hum = ch and ch:FindFirstChildOfClass("Humanoid")
    local root = ch and (ch:FindFirstChild("HumanoidRootPart") or (hum and hum.RootPart))
    if hum and root and hum.Health > 0 then return ch, hum, root end
    task.wait(0.1)
  until os.clock() > deadline
  error(LP and "The character isn't there (not spawned yet, or dead)" or "This client has no LocalPlayer", 0)
end
local function keycode(name)
  local ok, code = pcall(function() return Enum.KeyCode[name] end)
  if ok and code then return code end
  -- KeyCode names in any case: "leftshift", "PAGEUP"
  local want = string.lower(tostring(name))
  for _, item in ipairs(Enum.KeyCode:GetEnumItems()) do
    if string.lower(item.Name) == want then return item end
  end
  error("There is no Enum.KeyCode." .. tostring(name), 0)
end
local function names(codes)
  local out = {}
  for i, c in ipairs(codes) do out[i] = c.Name end
  return out
end
local function child(parent, name)
  if parent == Players and name == "LocalPlayer" then return LP end
  if parent:IsA("Player") and name == "Character" then return parent.Character end
  local c = parent:FindFirstChild(name)
  if c then return c end
  if parent == game then
    local ok, s = pcall(function() return game:GetService(name) end)
    if ok and s then return s end
  end
  local base, nth = string.match(name, "^(.*)#(%d+)$")
  if base then
    local k = 0
    for _, x in ipairs(parent:GetChildren()) do
      if x.Name == base then
        k += 1
        if k == tonumber(nth) then return x end
      end
    end
  end
  return nil
end
local function resolve(path, timeout)
  local deadline = os.clock() + (timeout or 0)
  local first, cur = path[1], nil
  repeat
    if first == "game" or first == "Game" then cur = game
    elseif first == "workspace" or first == "Workspace" then cur = workspace
    elseif first == "LocalPlayer" then cur = LP
    elseif first == "Character" then cur = LP and LP.Character
    elseif LP and LP:FindFirstChild(first) then cur = LP:FindFirstChild(first)
    else cur = child(game, first) end
    if cur then break end
    task.wait(0.1)
  until os.clock() > deadline
  if not cur then error("Nothing called " .. tostring(first), 0) end
  for i = 2, #path do
    local name = path[i]
    local nxt = child(cur, name)
    while not nxt and os.clock() < deadline do
      task.wait(0.1)
      nxt = child(cur, name)
    end
    if not nxt then error("No " .. name .. " in " .. cur:GetFullName(), 0) end
    cur = nxt
  end
  return cur
end
local function goalOf(t)
  if type(t) == "table" and type(t[1]) == "number" then return Vector3.new(t[1], t[2], t[3]) end
  local inst = resolve(t, 0)
  if inst:IsA("BasePart") then return inst.Position end
  if inst:IsA("Model") then return inst:GetPivot().Position end
  if inst:IsA("Attachment") then return inst.WorldPosition end
  local part = inst:FindFirstAncestorWhichIsA("BasePart") or inst:FindFirstAncestorWhichIsA("Model")
  if part then return part:IsA("Model") and part:GetPivot().Position or part.Position end
  error(inst:GetFullName() .. " (a " .. inst.ClassName .. ") has no position", 0)
end
local function visible(o)
  local cur = o
  while cur and cur ~= game do
    if cur:IsA("GuiObject") and not cur.Visible then return false end
    if cur:IsA("LayerCollector") then return cur.Enabled ~= false end
    cur = cur.Parent
  end
  return false
end
local function face(root, dir, moveCamera)
  local pos = root.Position
  root.CFrame = CFrame.lookAt(pos, pos + dir)
  local cam = workspace.CurrentCamera
  if moveCamera and cam then
    local off = cam.CFrame.Position - pos
    local back = Vector3.new(off.X, 0, off.Z).Magnitude
    if back < 2 then back = 10 end
    local up = off.Y
    if math.abs(up) < 1 then up = 4 end
    cam.CFrame = CFrame.lookAt(pos - dir * back + Vector3.new(0, up, 0), pos + Vector3.new(0, up * 0.25, 0))
  end
  return { look = v3(root.CFrame.LookVector), camera = cam and v3(cam.CFrame.LookVector) or nil }
end
local MOUSE = { Enum.UserInputType.MouseButton1, Enum.UserInputType.MouseButton2, Enum.UserInputType.MouseButton3 }
local function pressAt(x, y, button, hold, target, touch)
  local want = touch and Enum.UserInputType.Touch or MOUSE[button + 1]
  local began, ended
  local c1 = UIS.InputBegan:Connect(function(io) if io.UserInputType == want and not began then began = io end end)
  local c2 = UIS.InputEnded:Connect(function(io) if io.UserInputType == want and not ended then ended = io end end)
  local inset = GuiService:GetGuiInset()
  local gx, gy = x - inset.X, y - inset.Y
  local fired = {}
  local function fire(sig, name, ...)
    local n = 0
    local okc, conns = pcall(getconnections, sig)
    if okc and type(conns) == "table" then n = #conns end
    local okf, err = pcall(firesignal, sig, ...)
    fired[#fired + 1] = { signal = name, handlers = n, ok = okf, error = (not okf) and tostring(err) or nil }
  end
  if touch then
    VIM:SendTouchEvent(1, 0, x, y)
  else
    VIM:SendMouseMoveEvent(x, y, game)
    task.wait()
    VIM:SendMouseButtonEvent(x, y, button, true, game, 1)
  end
  task.wait()
  local button1 = touch or button == 0
  if target then
    if began then fire(target.InputBegan, "InputBegan", began) end
    if target:IsA("GuiButton") then
      if button1 then fire(target.MouseButton1Down, "MouseButton1Down", gx, gy)
      elseif button == 1 then fire(target.MouseButton2Down, "MouseButton2Down", gx, gy) end
    end
  end
  if hold > 0 then task.wait(hold) end
  if touch then VIM:SendTouchEvent(1, 2, x, y) else VIM:SendMouseButtonEvent(x, y, button, false, game, 1) end
  task.wait()
  c1:Disconnect()
  c2:Disconnect()
  if target then
    if ended or began then fire(target.InputEnded, "InputEnded", ended or began) end
    if target:IsA("GuiButton") then
      if button1 then
        fire(target.MouseButton1Up, "MouseButton1Up", gx, gy)
        fire(target.MouseButton1Click, "MouseButton1Click")
        if target.Active then fire(target.Activated, "Activated", ended or began, 1) end
      elseif button == 1 then
        fire(target.MouseButton2Up, "MouseButton2Up", gx, gy)
        fire(target.MouseButton2Click, "MouseButton2Click")
      end
    end
  end
  local vp = workspace.CurrentCamera and workspace.CurrentCamera.ViewportSize
  return { x = x, y = y, gui = target and target:GetFullName() or nil, fired = fired, input = began ~= nil, viewport = vp and { vp.X, vp.Y } or nil }
end
local function buttonAt(x, y)
  local pg = LP and LP:FindFirstChildOfClass("PlayerGui")
  if not pg then return nil end
  local inset = GuiService:GetGuiInset()
  for _, o in ipairs(pg:GetGuiObjectsAtPosition(x - inset.X, y - inset.Y)) do
    if o:IsA("GuiButton") and visible(o) then return o end
  end
  return nil
end
`;

const BODIES = {
  keys: String.raw`
local codes = {}
if ARGS.mode == "all" then
  -- every key the client sees as down, whoever pressed it
  for _, k in ipairs(UIS:GetKeysPressed()) do codes[#codes + 1] = k.KeyCode end
else
  for i, n in ipairs(ARGS.keys) do codes[i] = keycode(n) end
end
if ARGS.mode == "tap" or ARGS.mode == "down" then
  for _, c in ipairs(codes) do VIM:SendKeyEvent(true, c, false, game) end
end
if ARGS.mode == "tap" then
  if ARGS.hold > 0 then task.wait(ARGS.hold) else task.wait() end
end
if ARGS.mode ~= "down" then
  for i = #codes, 1, -1 do VIM:SendKeyEvent(false, codes[i], false, game) end
end
return done({ keys = names(codes), mode = ARGS.mode == "all" and "up" or ARGS.mode, hold = ARGS.hold })
`,
  move: String.raw`
local _, hum, root = body()
local codes = {}
for i, n in ipairs(ARGS.keys) do codes[i] = keycode(n) end
local from = root.Position
local peak = 0
for _, c in ipairs(codes) do VIM:SendKeyEvent(true, c, false, game) end
local ok, err = pcall(function()
  local t0 = os.clock()
  while true do
    local left = ARGS.seconds - (os.clock() - t0)
    if left <= 0 then break end
    task.wait(math.min(0.05, left))
    peak = math.max(peak, flat(root.Position, from))
  end
end)
for i = #codes, 1, -1 do VIM:SendKeyEvent(false, codes[i], false, game) end
if not ok then error(err, 0) end
peak = math.max(peak, flat(root.Position, from))
settle()
local to = root.Position
local dist = flat(to, from)
peak = math.max(peak, dist)
return done({ keys = names(codes), seconds = ARGS.seconds, from = v3(from), to = v3(to), distance = dist, peak = peak, moved = (to - from).Magnitude, walk_speed = hum.WalkSpeed, pulled_back = peak > 2 and dist < peak * 0.5 })
`,
  jump: String.raw`
local _, hum, root = body()
local S = Enum.HumanoidStateType
local function grounded()
  local s = hum:GetState()
  return s ~= S.Freefall and s ~= S.Jumping and s ~= S.FallingDown and s ~= S.Flying and s ~= S.Ragdoll
end
-- A humanoid in the air can't jump: wait (up to 1.5 s) until it stands.
local w0 = os.clock()
while not grounded() and os.clock() - w0 < 1.5 do task.wait(0.05) end
local states = {}
local y0 = root.Position.Y
local top = y0
local c1 = hum.StateChanged:Connect(function(_, new) states[#states + 1] = new.Name end)
local c2 = game:GetService("RunService").Heartbeat:Connect(function()
  if root.Position.Y > top then top = root.Position.Y end
end)
local function press()
  if ARGS.via == "humanoid" then
    hum.Jump = true
  else
    VIM:SendKeyEvent(true, Enum.KeyCode.Space, false, game)
    task.wait(ARGS.hold)
    VIM:SendKeyEvent(false, Enum.KeyCode.Space, false, game)
  end
end
press()
local tries = 1
local t0 = os.clock()
while os.clock() - t0 < 3 do
  task.wait(0.05)
  local jumped = table.find(states, "Jumping") ~= nil
  local last = states[#states]
  if jumped then
    if not ARGS.wait or last == "Landed" or last == "Running" or last == "RunningNoPhysics" then break end
  elseif tries < 2 and os.clock() - t0 > 0.4 and grounded() then
    -- the press didn't take (a player would press again)
    press()
    tries += 1
  elseif os.clock() - t0 > 1.2 then
    break
  end
end
c1:Disconnect()
c2:Disconnect()
return done({ jumped = table.find(states, "Jumping") ~= nil or top - y0 > 1, states = states, rise = top - y0, state = hum:GetState().Name, seconds = os.clock() - t0, tries = tries })
`,
  walkTo: String.raw`
local _, hum, root = body()
local goal = goalOf(ARGS.target)
local from = root.Position
local t0 = os.clock()
local arrived, finished = false, false
local conn = hum.MoveToFinished:Connect(function(reached) if reached then finished = true end end)
hum:MoveTo(goal)
local issued = os.clock()
local best, bestAt = flat(root.Position, goal), os.clock()
local closest = best
local jumps = 0
while true do
  local d = flat(root.Position, goal)
  if d < closest then closest = d end
  if d <= ARGS.within or finished then arrived = true break end
  if os.clock() - t0 >= ARGS.timeout then break end
  if hum.Health <= 0 or not root.Parent then
    conn:Disconnect()
    error("The character died on the way", 0)
  end
  if d < best - 0.3 then best, bestAt = d, os.clock() end
  if ARGS.jump and os.clock() - bestAt > 1 then
    hum.Jump = true
    jumps += 1
    bestAt = os.clock()
  end
  if os.clock() - issued > 5 then
    hum:MoveTo(goal)
    issued = os.clock()
  end
  task.wait(0.1)
end
conn:Disconnect()
if not arrived then hum:MoveTo(root.Position) end
local seconds = os.clock() - t0
local reachedAt = flat(root.Position, goal)
settle()
local p = root.Position
local d = flat(p, goal)
-- Judged where it stays: a server that simulates the character itself can move it back,
-- after it got there, or on the way (it got over 2 studs closer, then lost more than half of that).
local kept = d <= math.max(ARGS.within, reachedAt + 1)
local gained = flat(from, goal) - closest
local undone = not arrived and gained > 2 and d - closest > gained * 0.5
return done({ arrived = arrived and kept, pulled_back = (arrived and not kept) or undone, goal = v3(goal), from = v3(from), position = v3(p), distance = d, closest = math.min(closest, d), seconds = seconds, jumps = jumps })
`,
  character: String.raw`
local deadline = os.clock() + ARGS.timeout
local ch, hum, root
repeat
  ch = LP and LP.Character
  hum = ch and ch:FindFirstChildOfClass("Humanoid")
  root = ch and (ch:FindFirstChild("HumanoidRootPart") or (hum and hum.RootPart))
  if hum and root and hum.Health > 0 then break end
  task.wait(0.1)
until os.clock() > deadline
if not (hum and root and hum.Health > 0) then
  error(LP and "The character didn't appear in time" or "This client has no LocalPlayer", 0)
end
local okMode, mode = pcall(function() return workspace.AuthorityMode.Name end)
return done({ name = ch.Name, position = v3(root.Position), look = v3(root.CFrame.LookVector), health = hum.Health, max_health = hum.MaxHealth, state = hum:GetState().Name, walk_speed = hum.WalkSpeed, jump_power = hum.JumpPower, jump_height = hum.JumpHeight, use_jump_power = hum.UseJumpPower, hip_height = hum.HipHeight, authority_mode = okMode and mode or nil })
`,
  lookAt: String.raw`
local _, _, root = body()
local goal = goalOf(ARGS.target)
local pos = root.Position
local dir = Vector3.new(goal.X - pos.X, 0, goal.Z - pos.Z)
if dir.Magnitude < 0.001 then error("That is where the character stands", 0) end
local r = face(root, dir.Unit, ARGS.camera)
r.target = v3(goal)
return done(r)
`,
  turn: String.raw`
local _, _, root = body()
local cam = workspace.CurrentCamera
local base = (ARGS.camera and cam) and cam.CFrame.LookVector or root.CFrame.LookVector
local f = Vector3.new(base.X, 0, base.Z)
if f.Magnitude < 0.001 then f = Vector3.new(root.CFrame.LookVector.X, 0, root.CFrame.LookVector.Z) end
local dir = CFrame.Angles(0, -math.rad(ARGS.degrees), 0) * f.Unit
local r = face(root, dir, ARGS.camera)
r.degrees = ARGS.degrees
return done(r)
`,
  clickAt: String.raw`
local target = nil
if ARGS.gui and (ARGS.touch or ARGS.button <= 1) then target = buttonAt(ARGS.x, ARGS.y) end
return done(pressAt(ARGS.x, ARGS.y, ARGS.button, ARGS.hold, target, ARGS.touch))
`,
  clickGui: String.raw`
local obj = resolve(ARGS.path, ARGS.timeout)
if not obj:IsA("GuiObject") then error(obj:GetFullName() .. " is a " .. obj.ClassName .. ", not a GUI object", 0) end
if not ARGS.force then
  if not visible(obj) then error(obj:GetFullName() .. " isn't on screen (hidden, or its ScreenGui is disabled)", 0) end
  local okI, interactable = pcall(function() return obj.Interactable end)
  if okI and interactable == false then error(obj:GetFullName() .. " isn't interactable", 0) end
end
local inset = GuiService:GetGuiInset()
local x = obj.AbsolutePosition.X + obj.AbsoluteSize.X / 2 + inset.X
local y = obj.AbsolutePosition.Y + obj.AbsoluteSize.Y / 2 + inset.Y
local r = pressAt(x, y, 0, ARGS.hold, obj, false)
r.size = { obj.AbsoluteSize.X, obj.AbsoluteSize.Y }
return done(r)
`,
} as const;

export type HelperName = keyof typeof BODIES;

/** @internal The Luau that runs helper `name` with `args` (passed as JSON, decoded in the client). */
export function helperSource(name: HelperName, args: Record<string, unknown>, label: string): string {
  const firstLine = `-- rove-sdk: ${label}`.replace(/[\r\n]+/g, " ").slice(0, 120);
  return `${firstLine}\nlocal ARGS = game:GetService("HttpService"):JSONDecode(${luauString(JSON.stringify(args))})\n${PRELUDE}\n${BODIES[name]}`;
}

/**
 * Splits an instance path into names: `PlayerGui.Menu["Play Button"]`,
 * `game:GetService("Players").LocalPlayer.PlayerGui.Main.Play`,
 * `Workspace.Gates.Gate#2` (the second child called Gate). An array is used
 * as it is. The first name may be `game`, `workspace`, `LocalPlayer`,
 * `Character`, a child of the LocalPlayer (`PlayerGui`, `Backpack`...) or a
 * service.
 */
export function parsePath(path: string | readonly string[]): string[] {
  if (Array.isArray(path)) {
    if (path.length === 0 || !path.every((p) => typeof p === "string" && p !== "")) throw new TypeError("A path is a list of instance names");
    return [...path];
  }
  if (typeof path !== "string") throw new TypeError("A path is a string like PlayerGui.Menu.Play, or a list of names");
  const s = path.trim();
  const out: string[] = [];
  let i = 0;
  const readQuoted = (): string => {
    const q = s[i];
    if (q !== '"' && q !== "'") throw new TypeError(`Expected a quoted name at ${i} in ${path}`);
    i++;
    let name = "";
    while (i < s.length && s[i] !== q) {
      if (s[i] === "\\" && i + 1 < s.length) i++;
      name += s[i];
      i++;
    }
    if (s[i] !== q) throw new TypeError(`Unclosed quote in ${path}`);
    i++;
    return name;
  };
  const readName = (): string => {
    let name = "";
    while (i < s.length && !".[:".includes(s[i]!)) name += s[i++];
    return name.trim();
  };
  while (i < s.length) {
    const c = s[i];
    if (c === ".") {
      i++;
      continue;
    }
    if (c === "[") {
      i++;
      while (s[i] === " ") i++;
      out.push(readQuoted());
      while (s[i] === " ") i++;
      if (s[i] !== "]") throw new TypeError(`Expected ] at ${i} in ${path}`);
      i++;
      continue;
    }
    if (c === ":") {
      i++;
      const method = /^[A-Za-z]*/.exec(s.slice(i))![0];
      i += method.length;
      if (!/^(GetService|WaitForChild|FindFirstChild)$/.test(method)) throw new TypeError(`Only :GetService, :WaitForChild and :FindFirstChild work in a path (${path})`);
      while (s[i] === " ") i++;
      if (s[i] !== "(") throw new TypeError(`Expected ( after :${method} in ${path}`);
      i++;
      while (s[i] === " ") i++;
      out.push(readQuoted());
      while (s[i] === " " || s[i] === ",") {
        // :WaitForChild("x", 5): the timeout is the helper's own
        i++;
        while (i < s.length && s[i] !== ")") i++;
      }
      if (s[i] !== ")") throw new TypeError(`Expected ) in ${path}`);
      i++;
      continue;
    }
    const name = readName();
    if (!name) throw new TypeError(`Empty name in ${path}`);
    out.push(name);
  }
  if (out.length === 0) throw new TypeError("Empty path");
  return out;
}

const KEY_ALIASES: Record<string, string> = {
  space: "Space",
  " ": "Space",
  enter: "Return",
  return: "Return",
  tab: "Tab",
  esc: "Escape",
  escape: "Escape",
  backspace: "Backspace",
  delete: "Delete",
  del: "Delete",
  shift: "LeftShift",
  lshift: "LeftShift",
  rshift: "RightShift",
  ctrl: "LeftControl",
  control: "LeftControl",
  lctrl: "LeftControl",
  rctrl: "RightControl",
  alt: "LeftAlt",
  lalt: "LeftAlt",
  ralt: "RightAlt",
  up: "Up",
  down: "Down",
  left: "Left",
  right: "Right",
  arrowup: "Up",
  arrowdown: "Down",
  arrowleft: "Left",
  arrowright: "Right",
  "0": "Zero",
  "1": "One",
  "2": "Two",
  "3": "Three",
  "4": "Four",
  "5": "Five",
  "6": "Six",
  "7": "Seven",
  "8": "Eight",
  "9": "Nine",
  "-": "Minus",
  "=": "Equals",
  "[": "LeftBracket",
  "]": "RightBracket",
  "\\": "BackSlash",
  ";": "Semicolon",
  "'": "Quote",
  ",": "Comma",
  ".": "Period",
  "/": "Slash",
  "`": "Backquote",
};

/** An `Enum.KeyCode` name for a key: `"w"` -> `W`, `"space"` -> `Space`, `"1"` -> `One`, `"shift"` -> `LeftShift`; KeyCode names pass through. */
export function keyName(key: string): string {
  if (typeof key !== "string" || key === "") throw new TypeError("A key is an Enum.KeyCode name like W, Space or LeftShift");
  if (key.startsWith("Enum.KeyCode.")) return key.slice("Enum.KeyCode.".length);
  const alias = KEY_ALIASES[key.toLowerCase()] ?? KEY_ALIASES[key];
  if (alias) return alias;
  if (/^[a-z]$/i.test(key)) return key.toUpperCase();
  if (/^f([1-9]|1[0-5])$/i.test(key)) return key.toUpperCase();
  return key;
}

/** Directions `move()` understands, and their keys. */
export const DIRECTIONS: Record<string, string> = {
  forward: "W",
  forwards: "W",
  back: "S",
  backward: "S",
  backwards: "S",
  left: "A",
  right: "D",
};
