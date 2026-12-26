"""Luau source for the input helpers (run in a client through ``POST /execute``).

Each builder returns one script that does the action and returns a JSON
string (``HttpService:JSONEncode``) describing what happened. Values are put
in with :func:`lua`, never pasted as text, so a key name or a GUI path can't
inject code.

What Rove's engine does with these (checked against rust-client's input code
and in a live game): ``VirtualInputManager:SendKeyEvent`` drives
UserInputService, ContextActionService and the character's built-in movement
(WASD walks relative to the camera, Space jumps); ``SendMouseButtonEvent`` and
``SendTouchEvent`` reach UserInputService but are not hit-tested against GUI
buttons, so the click helpers also fire the button's own signals
(``MouseButton1Down/Up``, ``MouseButton1Click``, ``Activated``) with
``firesignal``, the way Rove's own GUI click does, unless the engine already
did.
"""

from __future__ import annotations

import math
from typing import Any, Sequence

__all__ = ["lua", "PRELUDE"]


def lua(value: Any) -> str:
    """A Python value as a Luau literal (nil, booleans, numbers, strings, lists, dicts)."""
    if value is None:
        return "nil"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError("numbers sent to Luau must be finite")
        return repr(value)
    if isinstance(value, str):
        out = ['"']
        for byte in value.encode("utf-8"):
            ch = chr(byte)
            if ch == '"':
                out.append('\\"')
            elif ch == "\\":
                out.append("\\\\")
            elif 32 <= byte < 127:
                out.append(ch)
            else:
                out.append(f"\\{byte:03d}")
        out.append('"')
        return "".join(out)
    if isinstance(value, (list, tuple)):
        return "{" + ", ".join(lua(v) for v in value) + "}"
    if isinstance(value, dict):
        return "{" + ", ".join(f"[{lua(k)}] = {lua(v)}" for k, v in value.items()) + "}"
    raise TypeError(f"can't send {type(value).__name__} to Luau")


PRELUDE = r"""
local Players = game:GetService("Players")
local HttpService = game:GetService("HttpService")
local UIS = game:GetService("UserInputService")
local player = Players.LocalPlayer
local function vim()
	local ok, service = pcall(function() return game:GetService("VirtualInputManager") end)
	if not ok or not service then error("VirtualInputManager isn't available in this client", 0) end
	return service
end
local function character()
	local c = player and player.Character
	if not c then error("no character: this client has no LocalPlayer.Character (is it in a game, and alive?)", 0) end
	return c
end
local function humanoid(c)
	local h = c:FindFirstChildOfClass("Humanoid")
	if not h then error("the character has no Humanoid", 0) end
	return h
end
local function rootpart(c, h)
	local r = c:FindFirstChild("HumanoidRootPart") or (h and h.RootPart) or c.PrimaryPart
	if not r then error("the character has no HumanoidRootPart", 0) end
	return r
end
local function v3(v) return { v.X, v.Y, v.Z } end
local function flat(a, b) return Vector3.new(a.X - b.X, 0, a.Z - b.Z).Magnitude end
local function keycode(name)
	local ok, k = pcall(function() return Enum.KeyCode[name] end)
	if not ok or k == nil then error("there is no KeyCode " .. tostring(name), 0) end
	return k
end
local function held()
	local out = {}
	for _, input in ipairs(UIS:GetKeysPressed()) do table.insert(out, input.KeyCode.Name) end
	return out
end
local function encode(t) return HttpService:JSONEncode(t) end
"""


def keys_script(action: str, keys: Sequence[str], duration: float) -> str:
    """press (down, wait, up), hold (down) or release (up) one or more keys."""
    assert action in ("press", "hold", "release")
    return PRELUDE + f"""
local V = vim()
local names = {lua(list(keys))}
local codes = {{}}
for i, name in ipairs(names) do codes[i] = keycode(name) end
local action = {lua(action)}
if action ~= "release" then
	for _, k in ipairs(codes) do V:SendKeyEvent(true, k, false, game) end
end
if action == "press" then
	task.wait({lua(float(duration))})
end
if action ~= "hold" then
	for i = #codes, 1, -1 do V:SendKeyEvent(false, codes[i], false, game) end
end
return encode({{ action = action, keys = names, held = held() }})
"""


def release_all_script() -> str:
    return PRELUDE + """
local V = vim()
local released = {}
for _, input in ipairs(UIS:GetKeysPressed()) do
	V:SendKeyEvent(false, input.KeyCode, false, game)
	table.insert(released, input.KeyCode.Name)
end
local at = UIS:GetMouseLocation()
for button = 0, 2 do
	local name = "MouseButton" .. (button + 1)
	if UIS:IsMouseButtonPressed(Enum.UserInputType[name]) then
		V:SendMouseButtonEvent(at.X, at.Y, button, false, game, 1)
		table.insert(released, name)
	end
end
return encode({ released = released, held = held() })
"""


def move_script(keys: Sequence[str], seconds: float) -> str:
    """Hold movement keys for ``seconds`` and report how far the character went."""
    return PRELUDE + f"""
local c = character()
local h = humanoid(c)
local r = rootpart(c, h)
local V = vim()
local names = {lua(list(keys))}
local codes = {{}}
for i, name in ipairs(names) do codes[i] = keycode(name) end
local seconds = {lua(float(seconds))}
local start = r.Position
local died = false
local dcon = h.Died:Connect(function() died = true end)
for _, k in ipairs(codes) do V:SendKeyEvent(true, k, false, game) end
local t0 = os.clock()
local direction = Vector3.zero
pcall(function()
	while os.clock() - t0 < seconds do
		task.wait(math.min(0.1, math.max(0, seconds - (os.clock() - t0))))
		if h.MoveDirection.Magnitude > 0 then direction = h.MoveDirection end
		if died or not r.Parent then break end
	end
end)
for i = #codes, 1, -1 do V:SendKeyEvent(false, codes[i], false, game) end
local elapsed = os.clock() - t0
dcon:Disconnect()
local finish = if r.Parent then r.Position else start
return encode({{
	keys = names, start = v3(start), finish = v3(finish),
	distance = (finish - start).Magnitude, horizontal = flat(finish, start),
	move_direction = v3(direction), seconds = elapsed, died = died,
	state = h:GetState().Name, walk_speed = h.WalkSpeed,
}})
"""


def jump_script(hold: float, observe: float, use_key: bool) -> str:
    return PRELUDE + f"""
local c = character()
local h = humanoid(c)
local r = rootpart(c, h)
local hold, observe, use_key = {lua(float(hold))}, {lua(float(observe))}, {lua(use_key)}
local states = {{}}
-- At most 100 (the answer must stay under the 4000 bytes a returned value keeps).
local scon = h.StateChanged:Connect(function(_, new) if #states < 100 then table.insert(states, new.Name) end end)
local y0 = r.Position.Y
local peak = y0
local V = if use_key then vim() else nil
if use_key then V:SendKeyEvent(true, Enum.KeyCode.Space, false, game) else h.Jump = true end
local t0 = os.clock()
local released = not use_key
while os.clock() - t0 < observe do
	task.wait()
	if not released and os.clock() - t0 >= hold then
		V:SendKeyEvent(false, Enum.KeyCode.Space, false, game)
		released = true
	end
	if r.Parent then peak = math.max(peak, r.Position.Y) end
end
if not released then V:SendKeyEvent(false, Enum.KeyCode.Space, false, game) end
scon:Disconnect()
local jumped = false
for _, s in ipairs(states) do
	if s == "Jumping" or s == "Freefall" then jumped = true end
end
return encode({{ jumped = jumped, states = states, start_y = y0, peak_y = peak, rise = peak - y0, state = h:GetState().Name }})
"""


def walk_to_script(target: Sequence[float], timeout: float, tolerance: float, stuck_after: float) -> str:
    """Humanoid:MoveTo, re-issued past Roblox's 8-second limit, until arrival, a stall, or the timeout.

    Arrival is checked by distance as well as ``MoveToFinished``, because a
    predictor (Rove's) may stop at the goal without firing ``true``."""
    x, y, z = (float(v) for v in target)
    return PRELUDE + f"""
local c = character()
local h = humanoid(c)
local r = rootpart(c, h)
local target = Vector3.new({lua(x)}, {lua(y)}, {lua(z)})
local timeout, tolerance, stuck_after = {lua(float(timeout))}, {lua(float(tolerance))}, {lua(float(stuck_after))}
local start = r.Position
local finished = nil
local fcon = h.MoveToFinished:Connect(function(ok) finished = ok end)
local died = false
local dcon = h.Died:Connect(function() died = true end)
h:MoveTo(target)
local t0 = os.clock()
local issued = t0
local best, best_at = flat(r.Position, target), t0
local reached, stuck, reissued, event = false, false, 0, nil
while true do
	task.wait(0.1)
	if died or not r.Parent then break end
	local d = flat(r.Position, target)
	if finished ~= nil then event = finished end
	if d <= tolerance or finished == true then reached = true break end
	if d < best - 0.5 then best, best_at = d, os.clock() end
	if os.clock() - best_at > stuck_after then stuck = true break end
	if os.clock() - t0 >= timeout then break end
	if finished == false or os.clock() - issued > 7 then
		finished = nil
		h:MoveTo(target)
		issued = os.clock()
		reissued += 1
	end
end
fcon:Disconnect()
dcon:Disconnect()
if not reached and r.Parent and not died then h:MoveTo(r.Position) end
local finish = if r.Parent then r.Position else start
return encode({{
	reached = reached, stuck = stuck, died = died, timed_out = not reached and not stuck and not died,
	start = v3(start), finish = v3(finish), target = v3(target), distance = flat(finish, target),
	seconds = os.clock() - t0, reissued = reissued, move_to_finished = event,
}})
"""


def look_script(mode: str, value: Sequence[float], camera: bool, turn_character: bool) -> str:
    """Point the camera (keeping its distance and pitch) and the character along a flat direction.

    ``mode`` "at": toward the point ``value``; "turn": ``value[0]`` degrees
    from where the camera faces now (positive turns right)."""
    assert mode in ("at", "turn")
    args = [float(v) for v in value]
    return PRELUDE + f"""
local c = character()
local h = humanoid(c)
local r = rootpart(c, h)
local mode, args = {lua(mode)}, {lua(args)}
local camera, turn_character = {lua(camera)}, {lua(turn_character)}
local cam = workspace.CurrentCamera
local pos = r.Position
local dir
if mode == "at" then
	local t = Vector3.new(args[1], args[2], args[3])
	dir = Vector3.new(t.X - pos.X, 0, t.Z - pos.Z)
	if dir.Magnitude < 1e-3 then error("that point is where the character stands", 0) end
	dir = dir.Unit
else
	local look = if cam then cam.CFrame.LookVector else r.CFrame.LookVector
	local f = Vector3.new(look.X, 0, look.Z)
	if f.Magnitude < 1e-3 then f = Vector3.new(r.CFrame.LookVector.X, 0, r.CFrame.LookVector.Z) end
	dir = CFrame.Angles(0, math.rad(-args[1]), 0):VectorToWorldSpace(f.Unit)
end
if camera and cam then
	local cf = cam.CFrame
	local focus = cam.Focus.Position
	if (focus - pos).Magnitude > 25 then focus = pos + Vector3.new(0, 1.5, 0) end
	local dist = math.max((cf.Position - focus).Magnitude, 0.5)
	local pitch = math.asin(math.clamp(cf.LookVector.Y, -0.99, 0.99))
	local look = Vector3.new(dir.X * math.cos(pitch), math.sin(pitch), dir.Z * math.cos(pitch))
	local at = focus - look * dist
	cam.CFrame = CFrame.lookAt(at, at + look)
end
if turn_character then r.CFrame = CFrame.lookAt(pos, pos + dir) end
return encode({{
	direction = v3(dir), camera_look = if cam then v3(cam.CFrame.LookVector) else nil,
	character_look = v3(r.CFrame.LookVector), position = v3(r.Position),
}})
"""


_CLICK_LIB = r"""
local GuiService = game:GetService("GuiService")
local fire = firesignal or function(signal, ...)
	for _, connection in ipairs(getconnections(signal)) do connection:Fire(...) end
end
local function inset()
	local ok, v = pcall(function() return GuiService:GetGuiInset() end)
	return if ok and v then v else Vector2.zero
end
local function layer(obj)
	local gui = obj:FindFirstAncestorWhichIsA("LayerCollector")
	return gui
end
local function onscreen(obj)
	local o = obj
	while o and o:IsA("GuiObject") do
		if not o.Visible then return false end
		o = o.Parent
	end
	local gui = layer(obj)
	if gui and gui:IsA("ScreenGui") and not gui.Enabled then return false end
	return true
end
local function center(obj)
	local p, s = obj.AbsolutePosition, obj.AbsoluteSize
	local gx, gy = p.X + s.X / 2, p.Y + s.Y / 2
	local gui = layer(obj)
	local i = if gui and gui:IsA("ScreenGui") and gui.IgnoreGuiInset then Vector2.zero else inset()
	return gx + i.X, gy + i.Y, gx, gy
end
local function button_at(gx, gy)
	local pg = player and player:FindFirstChildOfClass("PlayerGui")
	if not pg then return nil end
	local ok, hits = pcall(function() return pg:GetGuiObjectsAtPosition(gx, gy) end)
	if not ok or not hits then return nil end
	for _, obj in ipairs(hits) do
		if obj:IsA("GuiButton") and obj.Active then
			local interactable = true
			pcall(function() interactable = obj.Interactable end)
			if interactable ~= false then return obj end
		end
	end
	return nil
end
-- One press at screen point (sx, sy): real input first (VirtualInputManager),
-- then the GUI object's own signals for whatever the engine didn't deliver to
-- it: InputBegan/InputEnded with the press's InputObject, and for buttons
-- MouseButtonNDown/Up, MouseButtonNClick and Activated (Rove's own GUI click
-- fires the same ones).
local function press(sx, sy, button, target, touch, hold)
	local n = button + 1
	local fired = {}
	local cons = {}
	local is_gui = target ~= nil and target:IsA("GuiObject")
	local is_button = is_gui and target:IsA("GuiButton") and n <= 2
	local down, up, click = "MouseButton" .. n .. "Down", "MouseButton" .. n .. "Up", "MouseButton" .. n .. "Click"
	if is_gui then
		local names = { "InputBegan", "InputEnded" }
		if is_button then
			for _, name in ipairs({ down, up, click, "Activated" }) do table.insert(names, name) end
		end
		for _, name in ipairs(names) do
			local ok, signal = pcall(function() return target[name] end)
			if ok and signal then
				table.insert(cons, signal:Connect(function() fired[name] = (fired[name] or 0) + 1 end))
			end
		end
	end
	local kind = if touch then Enum.UserInputType.Touch else Enum.UserInputType["MouseButton" .. n]
	local input_object = nil
	local icon = UIS.InputBegan:Connect(function(io)
		if io.UserInputType == kind then input_object = io end
	end)
	local V = vim()
	if touch then
		V:SendTouchEvent(1, 0, sx, sy)
	else
		V:SendMouseMoveEvent(sx, sy, game)
		V:SendMouseButtonEvent(sx, sy, button, true, game, 1)
	end
	task.wait()
	icon:Disconnect()
	local i = inset()
	local gx, gy = sx - i.X, sy - i.Y
	local via = "input"
	if is_gui and not fired.InputBegan and input_object then
		fire(target.InputBegan, input_object)
		via = "signals"
	end
	if is_button and not fired[down] then
		fire(target[down], gx, gy)
		via = "signals"
	end
	task.wait(hold)
	if touch then
		V:SendTouchEvent(1, 2, sx, sy)
	else
		V:SendMouseButtonEvent(sx, sy, button, false, game, 1)
	end
	task.wait()
	if is_gui and not fired.InputEnded and input_object then
		fire(target.InputEnded, input_object)
		via = "signals"
	end
	if is_button then
		if not fired[up] then
			fire(target[up], gx, gy)
			via = "signals"
		end
		if not fired[click] and not fired.Activated then
			fire(target[click])
			if n == 1 and target.Active then fire(target.Activated, input_object, 1) end
			via = "signals"
		end
	end
	task.wait()
	local names = {}
	for name in pairs(fired) do table.insert(names, name) end
	table.sort(names)
	for _, con in ipairs(cons) do con:Disconnect() end
	return via, names
end
"""


def click_script(x: float, y: float, button: int, touch: bool, hold: float, gui: bool) -> str:
    """A click (or tap) at a screen point; the topmost active GUI button there gets it too."""
    return PRELUDE + _CLICK_LIB + f"""
local sx, sy = {lua(float(x))}, {lua(float(y))}
local i = inset()
local target = if {lua(gui)} then button_at(sx - i.X, sy - i.Y) else nil
local via, fired = press(sx, sy, {lua(int(button))}, target, {lua(touch)}, {lua(float(hold))})
return encode({{
	x = sx, y = sy, target = if target then target:GetFullName() else nil,
	class = if target then target.ClassName else nil, via = via, fired = fired, visible = if target then onscreen(target) else nil,
}})
"""


def click_gui_script(path: Sequence[str], button: int, touch: bool, hold: float, wait: float) -> str:
    """Find a GUI object by path and click (or tap) its center."""
    return PRELUDE + _CLICK_LIB + f"""
local path, wait_for = {lua(list(path))}, {lua(float(wait))}
local first = path[1]
local obj, from
if first == "game" then obj, from = game, 2
elseif first == "PlayerGui" then obj, from = (player and (player:FindFirstChildOfClass("PlayerGui") or player:WaitForChild("PlayerGui", wait_for))), 2
elseif first == "LocalPlayer" then obj, from = player, 2
elseif first == "Players" then obj, from = Players, 2
elseif first == "CoreGui" then obj, from = game:GetService("CoreGui"), 2
else obj, from = (player and player:FindFirstChildOfClass("PlayerGui")), 1 end
if not obj then error("this client has no PlayerGui (is it in a game?)", 0) end
for index = from, #path do
	local name = path[index]
	local nxt = nil
	if obj == game then pcall(function() nxt = game:GetService(name) end) end
	if obj == Players and name == "LocalPlayer" then nxt = player end
	if not nxt then nxt = obj:FindFirstChild(name) end
	if not nxt and wait_for > 0 then nxt = obj:WaitForChild(name, wait_for) end
	if not nxt then error("no GUI object at " .. table.concat(path, ".", 1, index), 0) end
	obj = nxt
end
if not obj:IsA("GuiObject") then error(obj:GetFullName() .. " is a " .. obj.ClassName .. ", not a GUI object", 0) end
local sx, sy = center(obj)
local via, fired = press(sx, sy, {lua(int(button))}, obj, {lua(touch)}, {lua(float(hold))})
return encode({{
	x = sx, y = sy, target = obj:GetFullName(), class = obj.ClassName,
	via = via, fired = fired, visible = onscreen(obj),
}})
"""


def character_script() -> str:
    """Where the character is and what it's doing."""
    return PRELUDE + """
local c = character()
local h = humanoid(c)
local r = rootpart(c, h)
local cam = workspace.CurrentCamera
return encode({
	position = v3(r.Position), look = v3(r.CFrame.LookVector), velocity = v3(r.AssemblyLinearVelocity),
	health = h.Health, max_health = h.MaxHealth, state = h:GetState().Name, walk_speed = h.WalkSpeed,
	jump_power = h.JumpPower, move_direction = v3(h.MoveDirection), sitting = h.Sit,
	camera_look = if cam then v3(cam.CFrame.LookVector) else nil, name = player.Name,
})
"""

