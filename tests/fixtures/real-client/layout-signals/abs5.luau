-- abs5: a waiter that resizes what it watches (alone, reading after its write, and beside a
-- thread that reads), destroyed objects, a BillboardGui whose part moves, and a ScrollingFrame
-- whose canvas shrinks at the top and scrolled.
-- Ground-truth probe for the real 0.751 client (Mac executor) and for Rove.
-- Rules: no :Connect anywhere (it crashes the Mac executor), only :Wait() loops in spawned threads;
-- every wait is bounded; only instances this probe makes are touched (the BillboardGui case
-- places its part by the camera's CFrame, which it only reads).
--
-- Output: one line per case, "<case>=ok <final values> | <tokens>". Tokens in order of happening:
--   frame steps   P PreRender, R RenderStepped, A PreAnimation, s PreSimulation, S Stepped,
--                 h PostSimulation, H Heartbeat, W a thread in task.wait() resumed
--   probe marks   !SETUP (case begins), !SET (the change is made), !END (line after the change),
--                 !RD/!RE (around a read), other !XX marks name later steps of a case
--   signal fires  <obj>.<prop>#<n>=<value read inside the resumed thread>
--                 <obj>~<name>  (Changed fired with that property name)
--   prop codes    aS AbsoluteSize, aP AbsolutePosition, aR AbsoluteRotation, tB TextBounds,
--                 tF TextFits, cS AbsoluteContentSize, gS AbsoluteCellSize, gN AbsoluteCellCount,
--                 kS AbsoluteCanvasSize, wS AbsoluteWindowSize, kP CanvasPosition, vS ViewportSize
local NAME = "abs5.txt"
local out = {}
local function emit(s)
	out[#out + 1] = s
	pcall(writefile, NAME, table.concat(out, "\n"))
end

local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local GuiService = game:GetService("GuiService")
local StarterGui = game:GetService("StarterGui")
local RepStorage = game:GetService("ReplicatedStorage")
local lp = Players.LocalPlayer
local pg = lp:WaitForChild("PlayerGui", 10)

local function fmt(v)
	local t = typeof(v)
	if t == "Vector2" then
		return string.format("%g,%g", v.X, v.Y)
	elseif t == "number" then
		return string.format("%g", v)
	elseif t == "boolean" then
		return v and "T" or "F"
	elseif t == "UDim2" then
		return string.format("{%g,%g,%g,%g}", v.X.Scale, v.X.Offset, v.Y.Scale, v.Y.Offset)
	end
	return (string.gsub(tostring(v), "%s", ""))
end
local function rect(g)
	return fmt(g.AbsolutePosition) .. "/" .. fmt(g.AbsoluteSize)
end
local function frames(n)
	for _ = 1, n do
		task.wait()
	end
end

-- Signal mode, seen by a thread waiting on a BindableEvent and on a property signal.
local function detectMode()
	local be = Instance.new("BindableEvent")
	local hit = false
	task.spawn(function()
		be.Event:Wait()
		hit = true
	end)
	be:Fire()
	local a = hit
	local folder = Instance.new("Folder")
	local hit2 = false
	task.spawn(function()
		folder:GetPropertyChangedSignal("Name"):Wait()
		hit2 = true
	end)
	folder.Name = "x"
	local b = hit2
	task.wait()
	be:Destroy()
	folder:Destroy()
	return (a and "immediate" or "deferred") .. "/" .. (b and "immediate" or "deferred") .. " later=" .. tostring(hit) .. "," .. tostring(hit2)
end

local exec = "?"
pcall(function()
	exec = tostring((identifyexecutor()))
end)
local inset = "?"
pcall(function()
	local a, b = GuiService:GetGuiInset()
	inset = fmt(a) .. ";" .. fmt(b)
end)
local mode = detectMode()

-- Probe GUIs go in PlayerGui unless a game script removes them there.
local ROOT, ROOTNAME = pg, "PlayerGui"
do
	local sg = Instance.new("ScreenGui")
	sg.Name = "AbsProbeSurvive"
	sg.ResetOnSpawn = false
	sg.Parent = pg
	frames(10)
	if sg.Parent ~= pg then
		ROOTNAME = "hui"
		local ok, h = pcall(function()
			return gethui()
		end)
		ROOT = (ok and typeof(h) == "Instance") and h or game:GetService("CoreGui")
	end
	pcall(function()
		sg:Destroy()
	end)
end
local fps = 0
do
	local t0 = os.clock()
	local n = 0
	while os.clock() - t0 < 1 do
		task.wait()
		n += 1
	end
	fps = n / (os.clock() - t0)
end
emit(string.format("HEADER exec=%s place=%d mode=%s root=%s viewport=%s inset=%s fps=%.1f",
	exec, game.PlaceId, mode, ROOTNAME, fmt(workspace.CurrentCamera.ViewportSize), inset, fps))

-- The case log.
local CASE = 0
local LOG = nil
local NLOG = 0
local MAXLOG = 700
local function ev(tok)
	if LOG and NLOG < MAXLOG then
		NLOG += 1
		LOG[NLOG] = tok
	end
end
local ALIVE = true
for _, m in { { "PreRender", "P" }, { "RenderStepped", "R" }, { "PreAnimation", "A" }, { "PreSimulation", "s" },
	{ "Stepped", "S" }, { "PostSimulation", "h" }, { "Heartbeat", "H" } } do
	local ok, sig = pcall(function()
		return RunService[m[1]]
	end)
	if ok and sig then
		local code = m[2]
		task.spawn(function()
			while ALIVE do
				sig:Wait()
				ev(code)
			end
		end)
	end
end
task.spawn(function()
	while ALIVE do
		task.wait()
		ev("W")
	end
end)

local CODE = {
	AbsoluteSize = "aS", AbsolutePosition = "aP", AbsoluteRotation = "aR", TextBounds = "tB", TextFits = "tF",
	AbsoluteContentSize = "cS", AbsoluteCellSize = "gS", AbsoluteCellCount = "gN", AbsoluteCanvasSize = "kS",
	AbsoluteWindowSize = "wS", CanvasPosition = "kP", ViewportSize = "vS",
}
local function watch(inst, prop, tag)
	local gen = CASE
	local ok, sig = pcall(function()
		return inst:GetPropertyChangedSignal(prop)
	end)
	if not ok then
		ev(tag .. "!nosig")
		return
	end
	task.spawn(function()
		local n = 0
		while ALIVE and gen == CASE do
			sig:Wait()
			if gen ~= CASE then
				return
			end
			n += 1
			local okv, v = pcall(function()
				return inst[prop]
			end)
			ev(tag .. "#" .. n .. "=" .. (okv and fmt(v) or "ERR"))
		end
	end)
end
local function watchChanged(inst, tag, filter)
	local gen = CASE
	task.spawn(function()
		while ALIVE and gen == CASE do
			local name = inst.Changed:Wait()
			if gen ~= CASE then
				return
			end
			if not filter or filter[name] then
				ev(tag .. "~" .. tostring(name))
			end
		end
	end)
end
-- Watch `props` of `inst` (and its Changed, unless changedFilter == false).
local function W(inst, tag, props, changedFilter)
	for _, p in props do
		watch(inst, p, tag .. "." .. (CODE[p] or p))
	end
	if changedFilter ~= false then
		watchChanged(inst, tag, changedFilter)
	end
end
local GB = { "AbsoluteSize", "AbsolutePosition", "AbsoluteRotation" }

local function case(name, setup, act, opts)
	opts = opts or {}
	CASE += 1
	LOG, NLOG = {}, 0
	local ctx
	local ok, err = pcall(function()
		ev("!SETUP")
		ctx = setup()
		frames(opts.settle or 3)
		ev("!SET")
		act(ctx)
		ev("!END")
		if opts.read then
			ev("!RD")
			opts.read(ctx)
			ev("!RE")
		end
		frames(opts.frames or 6)
	end)
	local log = LOG or {}
	LOG = nil
	local final = ""
	if ok and opts.final then
		local okf, s = pcall(opts.final, ctx)
		final = okf and tostring(s) or ("finalERR " .. tostring(s))
	end
	if ctx and ctx.cleanup then
		pcall(ctx.cleanup)
	end
	if ok then
		emit(name .. "=ok " .. final .. " | " .. table.concat(log, " "))
	else
		emit(name .. "=ERR " .. tostring(err) .. " | " .. table.concat(log, " "))
	end
end

local function newGui(props, parent)
	local sg = Instance.new("ScreenGui")
	sg.Name = "AbsProbe" .. CASE
	sg.ResetOnSpawn = false
	if props then
		for k, v in props do
			sg[k] = v
		end
	end
	if parent ~= false then
		sg.Parent = parent or ROOT
	end
	return sg
end
local function newFrame(parent, size, pos, class)
	local f = Instance.new(class or "Frame")
	f.Size = size or UDim2.fromOffset(100, 50)
	f.Position = pos or UDim2.fromOffset(10, 20)
	if parent then
		f.Parent = parent
	end
	return f
end

-- A ScreenGui with a 100x50 frame f at 10,20 and its child c (half its size, at 5,5).
local function base(extra)
	return function()
		local sg = newGui()
		local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
		f.Name = "F"
		local c = newFrame(f, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(5, 5))
		c.Name = "C"
		local x = { sg = sg, f = f, c = c }
		x.cleanup = function()
			sg:Destroy()
		end
		if extra then
			extra(x)
		end
		W(sg, "g", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(f, "f", GB)
		W(c, "c", GB)
		return x
	end
end
local function finalBase(x)
	return "f=" .. rect(x.f) .. " c=" .. rect(x.c)
end
local BIG = UDim2.fromOffset(200, 100)


local function vals(list)
	local o = {}
	for _, p in list do
		local ok, v = pcall(function()
			return p[1][p[2]]
		end)
		o[#o + 1] = p[3] .. "=" .. (ok and fmt(v) or "ERR")
	end
	return table.concat(o, " ")
end

-- F: a thread waiting on AbsoluteSize that resizes the frame it watches.
case("F01.waiterResizes", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	local gen = CASE
	task.spawn(function()
		local sig = x.f:GetPropertyChangedSignal("AbsoluteSize")
		for i = 1, 5 do
			sig:Wait()
			if gen ~= CASE then
				return
			end
			local v = x.f.AbsoluteSize
			ev("f.aS#" .. i .. "=" .. fmt(v))
			if i < 5 then
				x.f.Size = UDim2.fromOffset(v.X + 1, 50)
			end
		end
	end)
	x.f.Size = UDim2.fromOffset(120, 50)
end, { frames = 10, final = function(x)
	return "f=" .. rect(x.f)
end })
case("F02.waiterResizesAndReads", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	local gen = CASE
	task.spawn(function()
		local sig = x.f:GetPropertyChangedSignal("AbsoluteSize")
		for i = 1, 5 do
			sig:Wait()
			if gen ~= CASE then
				return
			end
			local v = x.f.AbsoluteSize
			ev("f.aS#" .. i .. "=" .. fmt(v))
			if i < 5 then
				x.f.Size = UDim2.fromOffset(v.X + 1, 50)
				ev("now=" .. fmt(x.f.AbsoluteSize))
			end
		end
	end)
	x.f.Size = UDim2.fromOffset(120, 50)
end, { frames = 10, final = function(x)
	return "f=" .. rect(x.f)
end })
-- Two waiters: one resizes, the other only logs.
case("F03.twoWaitersOneResizes", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	local gen = CASE
	W(x.f, "f", { "AbsoluteSize" }, false)
	task.spawn(function()
		local sig = x.f:GetPropertyChangedSignal("AbsoluteSize")
		for i = 1, 4 do
			sig:Wait()
			if gen ~= CASE then
				return
			end
			x.f.Size = UDim2.fromOffset(x.f.AbsoluteSize.X + 1, 50)
			ev("w" .. i)
		end
	end)
	x.f.Size = UDim2.fromOffset(120, 50)
end, { frames = 10, final = function(x)
	return "f=" .. rect(x.f)
end })

-- D: destroyed objects.
case("D01.destroyWatched", base(), function(x)
	x.f.Size = BIG
	x.f:Destroy()
end, { final = function(x)
	return "c=" .. rect(x.c)
end })
case("D02.destroyScreenGui", base(), function(x)
	x.f.Size = BIG
	x.sg:Destroy()
end)
case("D03.unparentThenDestroyLater", base(), function(x)
	x.f.Parent = nil
	frames(2)
	ev("!DE")
	x.f:Destroy()
end)

-- BB: a BillboardGui on a part in front of the camera, the part moving.
case("BB01.billboardPartMoves", function()
	local cam = workspace.CurrentCamera
	local p = Instance.new("Part")
	p.Anchored = true
	p.CanCollide = false
	p.Transparency = 1
	p.Size = Vector3.new(1, 1, 1)
	p.CFrame = cam.CFrame * CFrame.new(0, 0, -20)
	p.Parent = workspace
	local bb = Instance.new("BillboardGui")
	bb.Size = UDim2.fromOffset(100, 50)
	bb.AlwaysOnTop = true
	bb.Adornee = p
	bb.Parent = p
	local f = newFrame(bb, UDim2.fromScale(1, 1), UDim2.fromOffset(0, 0))
	W(bb, "b", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { p = p, bb = bb, f = f, cam = cam, cleanup = function()
		p:Destroy()
	end }
end, function(x)
	for i = 1, 3 do
		x.p.CFrame = x.cam.CFrame * CFrame.new(i, 0, -20)
		task.wait()
	end
end, { frames = 4, final = function(x)
	return "b=" .. rect(x.bb) .. " f=" .. rect(x.f)
end })

-- SF: a ScrollingFrame at the top of its canvas, the canvas shrinking.
case("SF01.topCanvasShrinks", function()
	local sg = newGui()
	local s = newFrame(sg, UDim2.fromOffset(200, 100), UDim2.fromOffset(10, 20), "ScrollingFrame")
	s.CanvasSize = UDim2.fromOffset(0, 400)
	W(s, "s", { "CanvasPosition", "AbsoluteCanvasSize", "AbsoluteWindowSize" })
	return { sg = sg, s = s, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.s.CanvasSize = UDim2.fromOffset(0, 50)
end, { final = function(x)
	return "kP=" .. fmt(x.s.CanvasPosition) .. " kS=" .. fmt(x.s.AbsoluteCanvasSize)
end })
case("SF02.scrolledCanvasShrinks", function()
	local sg = newGui()
	local s = newFrame(sg, UDim2.fromOffset(200, 100), UDim2.fromOffset(10, 20), "ScrollingFrame")
	s.CanvasSize = UDim2.fromOffset(0, 400)
	s.CanvasPosition = Vector2.new(0, 250)
	W(s, "s", { "CanvasPosition", "AbsoluteCanvasSize", "AbsoluteWindowSize" })
	return { sg = sg, s = s, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.s.CanvasSize = UDim2.fromOffset(0, 150)
end, { final = function(x)
	return "kP=" .. fmt(x.s.CanvasPosition) .. " kS=" .. fmt(x.s.AbsoluteCanvasSize)
end })

ALIVE = false
emit("DONE")
