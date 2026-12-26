-- abs3: follow-ups to abs1 and abs2 (when do layout-derived properties fire their change signals?)
-- Ground-truth probe for the real 0.751 client (Mac executor) and for Rove.
-- Rules: no :Connect anywhere (it crashes the Mac executor), only :Wait() loops in spawned threads;
-- every wait is bounded; only instances this probe makes are touched (the camera case swaps
-- CurrentCamera and puts it back).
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
local NAME = "abs3.txt"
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

local function finalF(x)
	return "f=" .. rect(x.f)
end

-- abs3 follow-ups (same log format as abs1).
MAXLOG = 4000
local function recorder(sigName, getSig, skip)
	local rec = { n = 0 }
	local gen = CASE
	rec.th = task.spawn(function()
		local ok, err = pcall(function()
			while gen == CASE do
				local a = getSig():Wait()
				if gen ~= CASE then
					return
				end
				if not (skip and skip[tostring(a)]) then
					rec.n += 1
					rec[#rec + 1] = tostring(a)
					ev(sigName .. "#" .. rec.n .. "=" .. tostring(a))
				end
			end
		end)
		if not ok then
			ev(sigName .. "!DIED:" .. fmt(tostring(err)))
		end
	end)
	return rec
end
local function fate(name, r)
	return name .. "[" .. coroutine.status(r.th) .. " n=" .. r.n .. " " .. table.concat(r, ",") .. "]"
end

-- N: first layouts that change nothing (a 0x0 frame at 0,0; an empty TextLabel) and a read of a
-- frame that was never in a GUI.
case("N10.zeroFrameFirstLayout", function()
	local sg = newGui()
	local f = newFrame(nil, UDim2.fromOffset(0, 0), UDim2.fromOffset(0, 0))
	W(f, "f", GB)
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
		f:Destroy()
	end }
end, function(x)
	x.f.Parent = x.sg
end, { final = finalF })
case("N11.emptyLabelFirstLayout", function()
	local sg = newGui()
	local t = Instance.new("TextLabel")
	t.Size = UDim2.fromOffset(200, 50)
	t.Text = ""
	W(t, "t", { "TextBounds", "TextFits", "AbsoluteSize" })
	return { sg = sg, t = t, cleanup = function()
		sg:Destroy()
		t:Destroy()
	end }
end, function(x)
	x.t.Parent = x.sg
end, { final = function(x)
	return "tB=" .. fmt(x.t.TextBounds) .. " tF=" .. fmt(x.t.TextFits)
end })
case("N12.readNeverParented", function()
	local f = newFrame(nil, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	W(f, "f", GB)
	return { f = f, cleanup = function()
		f:Destroy()
	end }
end, function(x)
	ev("v=" .. rect(x.f))
	x.f.Size = UDim2.fromOffset(40, 30)
	ev("v=" .. rect(x.f))
end, { final = finalF })

-- A: Changed waits from this thread after a Text write in PlayerGui (abs2 A01: the waiter stays
-- suspended for good). Is it that one waiter, the instance's Changed for every later waiter, or
-- PlayerGui only?
local function labelIn(parent)
	return function()
		local sg = newGui(nil, parent)
		local t = Instance.new("TextLabel")
		t.Size = UDim2.fromOffset(200, 50)
		t.Text = "Hi"
		t.Parent = sg
		local x = { sg = sg, t = t, cleanup = function()
			sg:Destroy()
		end }
		x.c1 = recorder("t~1", function()
			return t.Changed
		end)
		x.tx = recorder("t.Text", function()
			return t:GetPropertyChangedSignal("Text")
		end)
		return x
	end
end
local function textThenSize(x)
	x.t.Text = "Hello"
	ev("after1:" .. fate("c1", x.c1))
	x.c2 = recorder("t~2", function()
		return x.t.Changed
	end)
	x.t.Text = "Hello world"
	frames(2)
	ev("!SZ")
	x.t.Size = UDim2.fromOffset(300, 60)
	frames(2)
	ev("!NM")
	x.t.Name = "Renamed"
end
local function textFinal(x)
	return fate("c1", x.c1) .. " " .. fate("c2", x.c2) .. " " .. fate("tx", x.tx)
end
case("A11.labelPlayerGui", labelIn(nil), textThenSize, { final = textFinal })
case("A12.labelHui", labelIn((function()
	local ok, h = pcall(function()
		return gethui()
	end)
	return (ok and typeof(h) == "Instance") and h or game:GetService("CoreGui")
end)()), textThenSize, { final = textFinal })
case("A13.labelWorkspaceGui", labelIn(workspace), textThenSize, { final = textFinal })

-- P: a SurfaceGui the camera sees.
case("P10.surfaceGuiOnScreen", function()
	local cf = workspace.CurrentCamera.CFrame
	local part = Instance.new("Part")
	part.Anchored = true
	part.CanCollide = false
	part.Size = Vector3.new(8, 6, 0.2)
	part.CFrame = CFrame.lookAt(cf.Position + cf.LookVector * 12, cf.Position)
	part.Parent = workspace
	local sgui = Instance.new("SurfaceGui")
	sgui.Face = Enum.NormalId.Front
	sgui.SizingMode = Enum.SurfaceGuiSizingMode.FixedSize
	sgui.CanvasSize = Vector2.new(800, 600)
	sgui.AlwaysOnTop = true
	sgui.Adornee = part
	sgui.Parent = part
	local f = newFrame(sgui, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(0, 0))
	W(sgui, "sf", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { part = part, sgui = sgui, f = f, cleanup = function()
		part:Destroy()
	end }
end, function(x)
	x.sgui.CanvasSize = Vector2.new(400, 300)
	frames(4)
	ev("!PPS")
	x.sgui.SizingMode = Enum.SurfaceGuiSizingMode.PixelsPerStud
	x.sgui.PixelsPerStud = 50
	frames(4)
	ev("!PS")
	x.part.Size = Vector3.new(4, 3, 0.2)
end, { final = function(x)
	return "sf=" .. rect(x.sgui) .. " f=" .. rect(x.f)
end })

-- Z: the window goes fullscreen and back (GuiService:ToggleFullscreen). The camera's ViewportSize is
-- polled in every frame-step thread (VP<step>=value when it differs from the last value seen) and
-- waited on with a fresh CurrentCamera reference, Changed (CFrame/Focus skipped) and the property signal.
local VPLAST = nil
local VPCAM = nil
local function vpWatch()
	for _, m in { { "PreRender", "P" }, { "RenderStepped", "R" }, { "PreAnimation", "A" }, { "Stepped", "S" },
		{ "Heartbeat", "H" } } do
		local sig = RunService[m[1]]
		local code = m[2]
		task.spawn(function()
			while ALIVE and VPCAM do
				sig:Wait()
				if VPCAM then
					local v = VPCAM.ViewportSize
					if v ~= VPLAST then
						VPLAST = v
						ev("VP" .. code .. "=" .. fmt(v))
					end
				end
			end
		end)
	end
end
case("Z02.fullscreenDetail", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromScale(0.5, 0.5), UDim2.fromScale(0.25, 0.25))
	local cam = workspace.CurrentCamera
	VPCAM, VPLAST = cam, cam.ViewportSize
	vpWatch()
	local x = { sg = sg, f = f, cam = cam, cleanup = function()
		VPCAM = nil
		sg:Destroy()
	end }
	x.vs = recorder("cam.vS", function()
		return workspace.CurrentCamera:GetPropertyChangedSignal("ViewportSize")
	end)
	x.ch = recorder("cam~", function()
		return workspace.CurrentCamera.Changed
	end, { CFrame = true, Focus = true })
	x.fov = recorder("cam.fov", function()
		return workspace.CurrentCamera:GetPropertyChangedSignal("FieldOfView")
	end)
	W(sg, "g", { "AbsoluteSize" }, false)
	W(f, "f", { "AbsoluteSize" }, false)
	return x
end, function(x)
	ev("cam=" .. tostring(x.cam == workspace.CurrentCamera) .. " vp=" .. fmt(x.cam.ViewportSize))
	local before = x.cam.ViewportSize
	local ok, err = pcall(function()
		GuiService:ToggleFullscreen()
	end)
	ev("toggle=" .. tostring(ok) .. (ok and "" or (":" .. fmt(tostring(err)))))
	if not ok then
		pcall(writefile, "abs-cmd.txt", "display 1280x720")
	end
	local t0 = os.clock()
	while os.clock() - t0 < 6 and x.cam.ViewportSize == before do
		task.wait()
	end
	frames(20)
	ev("!BK fs=" .. fmt(x.cam.ViewportSize))
	if ok then
		pcall(function()
			GuiService:ToggleFullscreen()
		end)
	else
		pcall(writefile, "abs-cmd.txt", "display " .. math.floor(before.X) .. "x" .. math.floor(before.Y))
	end
	t0 = os.clock()
	while os.clock() - t0 < 10 and x.cam.ViewportSize ~= before do
		task.wait()
	end
	ev("back=" .. fmt(x.cam.ViewportSize))
	frames(20)
end, { settle = 3, frames = 2, final = function(x)
	return "vp=" .. fmt(x.cam.ViewportSize) .. " " .. fate("vs", x.vs) .. " " .. fate("ch", x.ch) .. " " .. fate("fov", x.fov)
		.. " g=" .. rect(x.sg) .. " f=" .. rect(x.f)
end })

ALIVE = false
emit("DONE")
