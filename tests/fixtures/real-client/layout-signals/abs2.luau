-- abs2: follow-ups to abs1 (when do layout-derived properties fire their change signals?)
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
local NAME = "abs2.txt"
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


-- abs2 follow-ups (same log format as abs1).

-- A: a thread waiting on Changed that never came back after Text / Padding writes in abs1.
-- Each waiter records into its own list (no ev) and its fate (DIED:<error>) if Wait throws.
local function recorder(inst, sigName, getSig)
	local rec = { n = 0 }
	local gen = CASE
	local th = task.spawn(function()
		local ok, err = pcall(function()
			while gen == CASE do
				local a = getSig():Wait()
				if gen ~= CASE then
					return
				end
				rec.n += 1
				rec[#rec + 1] = tostring(a)
				ev(sigName .. "#" .. rec.n .. "=" .. tostring(a))
			end
		end)
		if not ok then
			rec[#rec + 1] = "DIED:" .. tostring(err)
			ev(sigName .. "!DIED:" .. fmt(tostring(err)))
		end
	end)
	rec.th = th
	return rec
end
local function fate(name, r)
	return name .. "[" .. coroutine.status(r.th) .. " n=" .. r.n .. " " .. table.concat(r, ",") .. "]"
end
local function textCase(class, parentMode, props)
	return function()
		local sg = newGui()
		if parentMode == "rs" then
			sg.Parent = RepStorage
		end
		local t = Instance.new(class)
		t.Size = UDim2.fromOffset(200, 50)
		t.Font = Enum.Font.SourceSans
		t.TextSize = 14
		t.Text = "Hi"
		if props then
			for k, v in props do
				t[k] = v
			end
		end
		if parentMode ~= "none" then
			t.Parent = sg
		end
		local x = { sg = sg, t = t, cleanup = function()
			sg:Destroy()
			t:Destroy()
		end }
		x.ch = recorder(t, "t~", function()
			return t.Changed
		end)
		x.tx = recorder(t, "t.Text", function()
			return t:GetPropertyChangedSignal("Text")
		end)
		x.ct = recorder(t, "t.ContentText", function()
			return t:GetPropertyChangedSignal("ContentText")
		end)
		x.tb = recorder(t, "t.tB", function()
			return t:GetPropertyChangedSignal("TextBounds")
		end)
		return x
	end
end
local function textFates(x)
	return fate("ch", x.ch) .. " " .. fate("tx", x.tx) .. " " .. fate("ct", x.ct) .. " " .. fate("tb", x.tb)
		.. " tB=" .. fmt(x.t.TextBounds)
end
local function setText(x)
	x.t.Text = "Hello world"
	ev("after:" .. fate("ch", x.ch))
end
case("A01.textParented", textCase("TextLabel", "shown"), setText, { final = textFates })
case("A02.textUnparented", textCase("TextLabel", "none"), setText, { final = textFates })
case("A03.textNoAutoLocalize", textCase("TextLabel", "shown", { AutoLocalize = false }), setText, { final = textFates })
case("A04.textInRepStorageGui", textCase("TextLabel", "rs"), setText, { final = textFates })
case("A05.textButton", textCase("TextButton", "shown"), setText, { final = textFates })
case("A06.textBox", textCase("TextBox", "shown"), setText, { final = textFates })
case("A07.textSizeThenText", textCase("TextLabel", "shown"), function(x)
	x.t.TextSize = 20
	ev("mid:" .. fate("ch", x.ch))
	frames(2)
	ev("!TX")
	x.t.Text = "Hello world"
	ev("after:" .. fate("ch", x.ch))
end, { final = textFates })
case("A08.listPadding", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(200, 200))
	local l = Instance.new("UIListLayout")
	l.Parent = f
	newFrame(f, UDim2.fromOffset(10, 20))
	newFrame(f, UDim2.fromOffset(10, 20))
	local x = { sg = sg, l = l, cleanup = function()
		sg:Destroy()
	end }
	x.ch = recorder(l, "l~", function()
		return l.Changed
	end)
	x.pd = recorder(l, "l.Padding", function()
		return l:GetPropertyChangedSignal("Padding")
	end)
	x.cs = recorder(l, "l.cS", function()
		return l:GetPropertyChangedSignal("AbsoluteContentSize")
	end)
	return x
end, function(x)
	x.l.Padding = UDim.new(0, 8)
	ev("after:" .. fate("ch", x.ch))
end, { final = function(x)
	return fate("ch", x.ch) .. " " .. fate("pd", x.pd) .. " " .. fate("cs", x.cs) .. " cS=" .. fmt(x.l.AbsoluteContentSize)
end })
case("A09.paddingObject", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(200, 200))
	local p = Instance.new("UIPadding")
	p.Parent = f
	local x = { sg = sg, p = p, cleanup = function()
		sg:Destroy()
	end }
	x.ch = recorder(p, "p~", function()
		return p.Changed
	end)
	return x
end, function(x)
	x.p.PaddingLeft = UDim.new(0, 8)
	ev("after:" .. fate("ch", x.ch))
end, { final = function(x)
	return fate("ch", x.ch)
end })
case("A10.frameNameAndSize", function()
	local sg = newGui()
	local f = newFrame(sg)
	local x = { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
	x.ch = recorder(f, "f~", function()
		return f.Changed
	end)
	return x
end, function(x)
	x.f.Name = "Renamed"
	x.f.Size = BIG
	ev("after:" .. fate("ch", x.ch))
end, { final = function(x)
	return fate("ch", x.ch)
end })

-- R: what a read lays out (which objects fire at the read).
local function pair()
	return function()
		local sg = newGui()
		local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
		local c = newFrame(f, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(5, 5))
		local b = newFrame(sg, UDim2.fromScale(0.2, 0.2), UDim2.fromScale(0.5, 0.5))
		local b2 = newFrame(b, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(1, 1))
		W(sg, "g", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(c, "c", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(b, "b", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(b2, "b2", { "AbsoluteSize", "AbsolutePosition" }, false)
		return { sg = sg, f = f, c = c, b = b, b2 = b2, cleanup = function()
			sg:Destroy()
		end }
	end
end
case("R01.insetReadOneLeaf", pair(), function(x)
	x.sg.IgnoreGuiInset = true
	ev("v=" .. fmt(x.c.AbsolutePosition))
end)
case("R02.parentSizeReadChild", pair(), function(x)
	x.f.Size = BIG
	ev("v=" .. fmt(x.c.AbsoluteSize))
end)
case("R03.parentSizeReadParentPos", pair(), function(x)
	x.f.Size = BIG
	ev("v=" .. fmt(x.f.AbsolutePosition))
end)
case("R04.sizeReadOtherProp", pair(), function(x)
	x.f.Size = BIG
	ev("v=" .. fmt(x.f.Size) .. "," .. x.f.Name .. "," .. tostring(x.f.Visible))
end)
case("R05.insetReadScreenGui", pair(), function(x)
	x.sg.IgnoreGuiInset = true
	ev("v=" .. fmt(x.sg.AbsoluteSize))
end)
case("R06.sizeReadRotation", pair(), function(x)
	x.f.Size = BIG
	ev("v=" .. fmt(x.f.AbsoluteRotation))
end)

-- U: unparenting and coming back.
case("U01.unparentRead", base(), function(x)
	x.c.Parent = nil
	ev("v=" .. rect(x.c))
	frames(3)
	ev("!BK")
	x.c.Parent = x.f
end, { final = finalBase })
case("U02.unparentNoReadBack", base(), function(x)
	x.c.Parent = nil
	frames(3)
	ev("!BK")
	x.c.Parent = x.f
end, { final = finalBase })
case("U03.unparentResizeBack", base(), function(x)
	x.c.Parent = nil
	frames(2)
	ev("!SZ")
	x.c.Size = UDim2.fromScale(1, 1)
	frames(2)
	ev("!BK")
	x.c.Parent = x.f
end, { final = finalBase })
case("U04.screenGuiOutAndIn", base(), function(x)
	x.sg.Parent = nil
	frames(3)
	ev("!SZ")
	x.f.Size = BIG
	frames(3)
	ev("!BK")
	x.sg.Parent = ROOT
end, { final = finalBase })

-- P: which containers lay out (a Size change of a frame in a ScreenGui kept elsewhere).
local function placed(where)
	return function()
		local parent = where()
		local sg = newGui(nil, parent)
		local f = newFrame(sg, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(10, 20))
		W(sg, "g", { "AbsoluteSize", "AbsolutePosition" }, false)
		W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
		return { sg = sg, f = f, cleanup = function()
			sg:Destroy()
		end }
	end
end
local function grow(x)
	x.f.Size = UDim2.fromScale(0.25, 0.25)
end
local function finalP(x)
	return "g=" .. rect(x.sg) .. " f=" .. rect(x.f)
end
case("P01.inWorkspace", placed(function()
	return workspace
end), grow, { final = finalP })
case("P02.inLighting", placed(function()
	return game:GetService("Lighting")
end), grow, { final = finalP })
case("P03.inStarterGui", placed(function()
	return StarterGui
end), grow, { final = finalP })
case("P04.inRepStorageFolder", placed(function()
	local folder = Instance.new("Folder")
	folder.Name = "AbsProbeFolder"
	folder.Parent = RepStorage
	return folder
end), grow, { final = finalP })
case("P05.inHui", placed(function()
	local ok, h = pcall(function()
		return gethui()
	end)
	return (ok and typeof(h) == "Instance") and h or game:GetService("CoreGui")
end), grow, { final = finalP })
case("P06.frameInFolderNoGui", function()
	local folder = Instance.new("Folder")
	folder.Name = "AbsProbeLooseFolder"
	folder.Parent = RepStorage
	local f = newFrame(folder, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { f = f, cleanup = function()
		folder:Destroy()
	end }
end, function(x)
	x.f.Size = BIG
end, { final = function(x)
	return "f=" .. rect(x.f)
end })
case("P07.frameInPlayerGuiNoGui", function()
	local f = newFrame(ROOT, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { f = f, cleanup = function()
		f:Destroy()
	end }
end, function(x)
	x.f.Size = BIG
end, { final = function(x)
	return "f=" .. rect(x.f)
end })
case("P08.billboard", function()
	local part = Instance.new("Part")
	part.Anchored = true
	part.CanCollide = false
	part.Transparency = 1
	part.Position = workspace.CurrentCamera.CFrame.Position + workspace.CurrentCamera.CFrame.LookVector * 20
	part.Parent = workspace
	local bb = Instance.new("BillboardGui")
	bb.Size = UDim2.fromOffset(100, 50)
	bb.AlwaysOnTop = true
	bb.Adornee = part
	bb.Parent = part
	local f = newFrame(bb, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(0, 0))
	W(bb, "bb", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { bb = bb, f = f, cleanup = function()
		part:Destroy()
	end }
end, function(x)
	x.bb.Size = UDim2.fromOffset(200, 100)
end, { final = function(x)
	return "bb=" .. rect(x.bb) .. " f=" .. rect(x.f)
end })
case("P09.surfaceGui", function()
	local part = Instance.new("Part")
	part.Anchored = true
	part.CanCollide = false
	part.Size = Vector3.new(8, 6, 1)
	part.Position = Vector3.new(0, -500, 0)
	part.Parent = workspace
	local sgui = Instance.new("SurfaceGui")
	sgui.SizingMode = Enum.SurfaceGuiSizingMode.FixedSize
	sgui.CanvasSize = Vector2.new(800, 600)
	sgui.Adornee = part
	sgui.Parent = part
	local f = newFrame(sgui, UDim2.fromScale(0.5, 0.5), UDim2.fromOffset(0, 0))
	W(sgui, "sf", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { sgui = sgui, f = f, cleanup = function()
		part:Destroy()
	end }
end, function(x)
	x.sgui.CanvasSize = Vector2.new(400, 300)
end, { final = function(x)
	return "sf=" .. rect(x.sgui) .. " f=" .. rect(x.f)
end })

-- M: one frame step's work several times (a property set in RenderStepped, in Heartbeat and in a
-- task.defer of the same frame) and a value read back inside the AbsoluteSize thread.
case("M01.threeWritesOneFrame", base(), function(x)
	RunService.Heartbeat:Wait()
	ev("!hb")
	x.f.Size = UDim2.fromOffset(120, 60)
	RunService.RenderStepped:Wait()
	ev("!rs")
	x.f.Size = UDim2.fromOffset(140, 70)
	task.defer(function()
		ev("!df")
		x.f.Size = BIG
	end)
end, { final = finalBase })

-- C: CurrentCamera swap details (who is current after swapping back, the old camera's parent).
case("C03.cameraSwapDetail", function()
	local old = workspace.CurrentCamera
	local cam = Instance.new("Camera")
	cam.Name = "AbsProbeCam2"
	cam.Parent = workspace
	W(cam, "n", { "ViewportSize" }, false)
	W(old, "o", { "ViewportSize" }, false)
	return { old = old, cam = cam, cleanup = function()
		if workspace.CurrentCamera == cam then
			workspace.CurrentCamera = old
		end
		cam:Destroy()
	end }
end, function(x)
	ev("pre=" .. fmt(x.cam.ViewportSize) .. "/" .. fmt(x.old.ViewportSize))
	workspace.CurrentCamera = x.cam
	ev("cur=" .. tostring(workspace.CurrentCamera == x.cam) .. " oldParent=" .. tostring(x.old.Parent))
	frames(4)
	ev("mid=" .. fmt(x.cam.ViewportSize) .. "/" .. fmt(x.old.ViewportSize) .. " cur=" .. tostring(workspace.CurrentCamera == x.cam)
		.. " oldParent=" .. tostring(x.old.Parent))
	ev("!BK")
	workspace.CurrentCamera = x.old
	ev("cur=" .. tostring(workspace.CurrentCamera == x.old) .. " curName=" .. tostring(workspace.CurrentCamera and workspace.CurrentCamera.Name))
	frames(4)
	ev("end=" .. fmt(x.cam.ViewportSize) .. "/" .. fmt(x.old.ViewportSize) .. " cur=" .. tostring(workspace.CurrentCamera == x.old)
		.. " curName=" .. tostring(workspace.CurrentCamera and workspace.CurrentCamera.Name) .. " oldParent=" .. tostring(x.old.Parent))
end)

-- Z: the window changes size (real client: GuiService:ToggleFullscreen and back; Rove: the driver
-- sends a display change when the probe asks for one through abs-cmd.txt).
local function waitViewport(cam, from, seconds)
	local t0 = os.clock()
	while os.clock() - t0 < seconds do
		task.wait()
		if cam.ViewportSize ~= from then
			return true
		end
	end
	return false
end
case("Z01.windowResize", function()
	local sg = newGui()
	local sgi = newGui({ IgnoreGuiInset = true })
	local f = newFrame(sg, UDim2.fromScale(0.5, 0.5), UDim2.fromScale(0.25, 0.25))
	local o = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	local cam = workspace.CurrentCamera
	W(cam, "cam", { "ViewportSize" }, { ViewportSize = true })
	W(sg, "g", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(sgi, "gi", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(f, "f", { "AbsoluteSize", "AbsolutePosition" }, false)
	W(o, "o", { "AbsoluteSize", "AbsolutePosition" }, false)
	return { sg = sg, sgi = sgi, f = f, cam = cam, cleanup = function()
		sg:Destroy()
		sgi:Destroy()
	end }
end, function(x)
	local before = x.cam.ViewportSize
	local ok, err = pcall(function()
		GuiService:ToggleFullscreen()
	end)
	ev("toggle=" .. tostring(ok) .. (ok and "" or (":" .. fmt(tostring(err)))))
	local changed = ok and waitViewport(x.cam, before, 4)
	if not changed then
		pcall(writefile, "abs-cmd.txt", "display 1280x720")
		ev("asked=display")
		changed = waitViewport(x.cam, before, 8)
	end
	ev("changed=" .. tostring(changed) .. " now=" .. fmt(x.cam.ViewportSize))
	frames(30)
	ev("!BK")
	if ok then
		pcall(function()
			GuiService:ToggleFullscreen()
		end)
	else
		pcall(writefile, "abs-cmd.txt", "display " .. math.floor(before.X) .. "x" .. math.floor(before.Y))
	end
	local back = waitViewport(x.cam, x.cam.ViewportSize, 8)
	ev("back=" .. tostring(back) .. " now=" .. fmt(x.cam.ViewportSize))
	frames(30)
end, { settle = 3, frames = 3, final = function(x)
	return "vp=" .. fmt(x.cam.ViewportSize) .. " g=" .. rect(x.sg) .. " gi=" .. rect(x.sgi) .. " f=" .. rect(x.f)
end })

ALIVE = false
emit("DONE")
