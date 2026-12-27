-- abs1: when do layout-derived properties fire their change signals?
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
local NAME = "abs1.txt"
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

-- G: changes to a shown frame (and what its child and ScreenGui see).
case("G00.nothing", base(), function() end, { final = finalBase })
case("G01.size", base(), function(x)
	x.f.Size = BIG
end, { final = finalBase })
case("G02.sizeRead", base(), function(x)
	x.f.Size = BIG
end, { read = function(x)
	ev("v=" .. fmt(x.f.AbsoluteSize))
end, final = finalBase })
case("G03.sizeTwice", base(), function(x)
	x.f.Size = UDim2.fromOffset(150, 60)
	x.f.Size = BIG
end, { final = finalBase })
case("G04.sizeTwiceReadBetween", base(), function(x)
	x.f.Size = UDim2.fromOffset(150, 60)
	ev("v=" .. fmt(x.f.AbsoluteSize))
	x.f.Size = BIG
end, { final = finalBase })
case("G05.sizeSame", base(), function(x)
	x.f.Size = UDim2.fromOffset(100, 50)
end, { final = finalBase })
case("G06.sizeAndBack", base(), function(x)
	x.f.Size = BIG
	x.f.Size = UDim2.fromOffset(100, 50)
end, { final = finalBase })
case("G07.sizeAndBackRead", base(), function(x)
	x.f.Size = BIG
	ev("v=" .. fmt(x.f.AbsoluteSize))
	x.f.Size = UDim2.fromOffset(100, 50)
end, { final = finalBase })
case("G08.position", base(), function(x)
	x.f.Position = UDim2.fromOffset(30, 40)
end, { final = finalBase })
case("G09.positionRead", base(), function(x)
	x.f.Position = UDim2.fromOffset(30, 40)
end, { read = function(x)
	ev("v=" .. fmt(x.c.AbsolutePosition))
end, final = finalBase })
case("G10.rotation", base(), function(x)
	x.f.Rotation = 30
end, { final = function(x)
	return "fR=" .. fmt(x.f.AbsoluteRotation) .. " cR=" .. fmt(x.c.AbsoluteRotation) .. " " .. finalBase(x)
end })
case("G11.anchor", base(), function(x)
	x.f.AnchorPoint = Vector2.new(0.5, 0.5)
end, { final = finalBase })
case("G12.atRenderStepped", base(), function(x)
	RunService.RenderStepped:Wait()
	ev("!rs")
	x.f.Size = BIG
end, { final = finalBase })
case("G13.atHeartbeat", base(), function(x)
	RunService.Heartbeat:Wait()
	ev("!hb")
	x.f.Size = BIG
end, { final = finalBase })
case("G14.atStepped", base(), function(x)
	RunService.Stepped:Wait()
	ev("!st")
	x.f.Size = BIG
end, { final = finalBase })
case("G15.uiScaleAdd", base(), function(x)
	local u = Instance.new("UIScale")
	u.Scale = 2
	u.Parent = x.f
end, { final = finalBase })
case("G16.uiScaleChange", base(function(x)
	x.u = Instance.new("UIScale")
	x.u.Parent = x.f
end), function(x)
	x.u.Scale = 2
end, { final = finalBase })
case("G17.aspectAdd", base(), function(x)
	local a = Instance.new("UIAspectRatioConstraint")
	a.AspectRatio = 1
	a.Parent = x.f
end, { final = finalBase })
case("G18.sizeConstraintAdd", base(), function(x)
	local a = Instance.new("UISizeConstraint")
	a.MaxSize = Vector2.new(60, 30)
	a.Parent = x.f
end, { final = finalBase })
case("G19.paddingChange", base(function(x)
	x.p = Instance.new("UIPadding")
	x.p.Parent = x.f
end), function(x)
	x.p.PaddingLeft = UDim.new(0, 10)
end, { final = finalBase })
case("G20.autoSizeChild", base(function(x)
	x.f.AutomaticSize = Enum.AutomaticSize.XY
	x.c.Size = UDim2.fromOffset(150, 80)
end), function(x)
	x.c.Size = UDim2.fromOffset(200, 120)
end, { final = finalBase })
case("G21.childScalePosParentSize", base(function(x)
	x.c.Size = UDim2.fromOffset(20, 10)
	x.c.Position = UDim2.fromScale(0.5, 0.5)
end), function(x)
	x.f.Size = BIG
end, { final = finalBase })
case("G22.zIndex", base(), function(x)
	x.f.ZIndex = 5
end, { final = finalBase })
case("G23.reparent", base(function(x)
	x.b = newFrame(x.sg, UDim2.fromOffset(300, 200), UDim2.fromOffset(300, 10))
end), function(x)
	x.c.Parent = x.b
end, { final = finalBase })
case("G24.unparent", base(), function(x)
	x.c.Parent = nil
end, { final = finalBase })
case("G25.toFolderInGui", base(function(x)
	x.folder = Instance.new("Folder")
	x.folder.Parent = x.sg
end), function(x)
	x.c.Parent = x.folder
end, { final = finalBase })

-- N: first parenting (watchers connected before the object is in a shown ScreenGui).
local function fresh(size, pos, readBefore, sgProps, sgParent)
	return function()
		local sg = newGui(sgProps, sgParent)
		local f = newFrame(nil, size, pos)
		if readBefore then
			ev("pre=" .. rect(f))
		end
		W(f, "f", GB)
		return {
			sg = sg,
			f = f,
			cleanup = function()
				sg:Destroy()
				f:Destroy()
			end,
		}
	end
end
local HALF, QUARTER = UDim2.fromScale(0.5, 0.5), UDim2.fromScale(0.25, 0.25)
local function finalF(x)
	return "f=" .. rect(x.f)
end
case("N01.parentScale", fresh(HALF, QUARTER), function(x)
	x.f.Parent = x.sg
end, { final = finalF })
case("N02.parentOffset", fresh(UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20)), function(x)
	x.f.Parent = x.sg
end, { final = finalF })
case("N03.parentOffsetReadBefore", fresh(UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20), true), function(x)
	x.f.Parent = x.sg
end, { final = finalF })
case("N04.parentScaleReadBefore", fresh(HALF, QUARTER, true), function(x)
	x.f.Parent = x.sg
end, { final = finalF })
case("N05.parentScaleReadAfter", fresh(HALF, QUARTER), function(x)
	x.f.Parent = x.sg
end, { read = function(x)
	ev("v=" .. rect(x.f))
end, final = finalF })
case("N06.newScreenGuiTree", function()
	local sg = newGui(nil, false)
	local f = newFrame(sg, HALF, QUARTER)
	local c = newFrame(f, UDim2.fromOffset(40, 30), UDim2.fromOffset(5, 5))
	W(sg, "g", { "AbsoluteSize", "AbsolutePosition" })
	W(f, "f", GB)
	W(c, "c", GB)
	return { sg = sg, f = f, c = c, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.sg.Parent = ROOT
end, { final = function(x)
	return "g=" .. rect(x.sg) .. " f=" .. rect(x.f) .. " c=" .. rect(x.c)
end })
case("N07.parentIntoDisabled", fresh(HALF, QUARTER, false, { Enabled = false }), function(x)
	x.f.Parent = x.sg
	frames(6)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalF })
case("N08.parentIntoUnshown", fresh(HALF, QUARTER, false, nil, RepStorage), function(x)
	x.f.Parent = x.sg
	frames(6)
	ev("!MV")
	x.sg.Parent = ROOT
end, { final = finalF })
case("N09.parentIntoInvisibleParent", function()
	local sg = newGui()
	local holder = newFrame(sg, UDim2.fromOffset(300, 300), UDim2.fromOffset(0, 0))
	holder.Visible = false
	local f = newFrame(nil, HALF, QUARTER)
	W(f, "f", GB)
	return { sg = sg, holder = holder, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.f.Parent = x.holder
	frames(6)
	ev("!VI")
	x.holder.Visible = true
end, { final = finalF })

-- E: Enabled / Visible.
case("E01.disableEnable", base(), function(x)
	x.sg.Enabled = false
	frames(4)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalBase })
case("E02.sizeWhileDisabled", base(), function(x)
	x.sg.Enabled = false
	frames(3)
	ev("!SZ")
	x.f.Size = BIG
	frames(6)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalBase })
case("E03.sizeWhileDisabledRead", base(), function(x)
	x.sg.Enabled = false
	frames(3)
	ev("!SZ")
	x.f.Size = BIG
	ev("v=" .. fmt(x.f.AbsoluteSize))
	frames(6)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalBase })
case("E04.sizeWhileInvisible", base(), function(x)
	x.f.Visible = false
	frames(3)
	ev("!SZ")
	x.f.Size = BIG
	frames(6)
	ev("!VI")
	x.f.Visible = true
end, { final = finalBase })
case("E05.hideShow", base(), function(x)
	x.f.Visible = false
	frames(4)
	ev("!VI")
	x.f.Visible = true
end, { final = finalBase })
case("E06.childSizeParentHidden", base(), function(x)
	x.f.Visible = false
	frames(3)
	ev("!SZ")
	x.c.Size = UDim2.fromScale(1, 1)
	frames(6)
	ev("!VI")
	x.f.Visible = true
end, { final = finalBase })

-- V: ScreenGui inset and screen insets (the GUI root moves), and the camera viewport.
case("V01.ignoreGuiInset", base(), function(x)
	x.sg.IgnoreGuiInset = true
end, { final = function(x)
	return "g=" .. rect(x.sg) .. " " .. finalBase(x)
end })
case("V02.screenInsetsNone", base(), function(x)
	x.sg.ScreenInsets = Enum.ScreenInsets.None
end, { final = function(x)
	return "g=" .. rect(x.sg) .. " " .. finalBase(x)
end })
case("V03.screenInsetsDevice", base(), function(x)
	x.sg.ScreenInsets = Enum.ScreenInsets.DeviceSafeInsets
end, { final = function(x)
	return "g=" .. rect(x.sg) .. " " .. finalBase(x)
end })

-- T: text metrics.
local function txt(class, props, parented, sgProps)
	return function()
		local sg = newGui(sgProps)
		local t = Instance.new(class or "TextLabel")
		t.Size = UDim2.fromOffset(200, 50)
		t.Position = UDim2.fromOffset(10, 20)
		t.Font = Enum.Font.SourceSans
		t.TextSize = 14
		t.Text = "Hi"
		if props then
			for k, v in props do
				t[k] = v
			end
		end
		if parented ~= false then
			t.Parent = sg
		end
		W(t, "t", { "TextBounds", "TextFits", "AbsoluteSize" })
		return { sg = sg, t = t, cleanup = function()
			sg:Destroy()
			t:Destroy()
		end }
	end
end
local function finalT(x)
	return "tB=" .. fmt(x.t.TextBounds) .. " tF=" .. fmt(x.t.TextFits) .. " aS=" .. fmt(x.t.AbsoluteSize)
end
local HW = "Hello world"
case("T01.text", txt(), function(x)
	x.t.Text = HW
end, { final = finalT })
case("T02.textRead", txt(), function(x)
	x.t.Text = HW
end, { read = function(x)
	ev("v=" .. fmt(x.t.TextBounds))
end, final = finalT })
case("T03.textSize", txt(), function(x)
	x.t.TextSize = 28
end, { final = finalT })
case("T04.textTwice", txt(), function(x)
	x.t.Text = "Hello"
	x.t.Text = HW
end, { final = finalT })
case("T05.parentFirst", txt(nil, nil, false), function(x)
	x.t.Parent = x.sg
end, { final = finalT })
case("T06.unparentedText", txt(nil, nil, false), function(x)
	x.t.Text = HW
end, { final = finalT })
case("T07.unparentedTextRead", txt(nil, nil, false), function(x)
	x.t.Text = HW
end, { read = function(x)
	ev("v=" .. fmt(x.t.TextBounds))
end, final = finalT })
case("T08.fitsOverflow", txt(nil, { Size = UDim2.fromOffset(60, 20) }), function(x)
	x.t.Text = "Hello world this is long"
end, { final = finalT })
case("T09.wrapResize", txt(nil, { TextWrapped = true, Text = "Hello world this is a long line of text" }), function(x)
	x.t.Size = UDim2.fromOffset(100, 50)
end, { final = finalT })
case("T10.scaledResize", txt(nil, { TextScaled = true }), function(x)
	x.t.Size = UDim2.fromOffset(400, 100)
end, { final = finalT })
case("T11.fontEnum", txt(), function(x)
	x.t.Font = Enum.Font.GothamBold
end, { frames = 12, final = finalT })
case("T12.fontFreshFace", txt(), function(x)
	x.t.Font = Enum.Font.Creepster
end, { frames = 20, final = finalT })
case("T13.button", txt("TextButton"), function(x)
	x.t.Text = HW
end, { final = finalT })
case("T14.box", txt("TextBox"), function(x)
	x.t.Text = HW
end, { final = finalT })
case("T15.textWhileDisabled", txt(), function(x)
	x.sg.Enabled = false
	frames(3)
	ev("!TX")
	x.t.Text = HW
	frames(6)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalT })
case("T16.textWhileInvisible", txt(), function(x)
	x.t.Visible = false
	frames(3)
	ev("!TX")
	x.t.Text = HW
	frames(6)
	ev("!VI")
	x.t.Visible = true
end, { final = finalT })
case("T17.autoSizeText", txt(nil, { AutomaticSize = Enum.AutomaticSize.X, Size = UDim2.fromOffset(0, 20) }), function(x)
	x.t.Text = "Hello world, a longer one"
end, { final = finalT })
case("T18.richText", txt(nil, { RichText = true }), function(x)
	x.t.Text = "<b>Hello</b> world"
end, { final = finalT })

-- L: UI layouts.
local function lay(class, nKids, props, kidSize, unparented)
	return function()
		local sg = newGui()
		local holder = sg
		if unparented then
			holder = nil
		end
		local f = newFrame(holder, UDim2.fromOffset(200, 200), UDim2.fromOffset(10, 20))
		local l = Instance.new(class or "UIListLayout")
		if props then
			for k, v in props do
				l[k] = v
			end
		end
		l.Parent = f
		local kids = {}
		for i = 1, nKids or 1 do
			kids[i] = newFrame(f, kidSize or UDim2.fromOffset(10, 20))
			kids[i].Name = "K" .. i
		end
		local watched = { "AbsoluteContentSize" }
		if class == "UIGridLayout" then
			watched = { "AbsoluteContentSize", "AbsoluteCellSize", "AbsoluteCellCount" }
		end
		W(l, "l", watched)
		if kids[1] then
			W(kids[1], "k1", { "AbsolutePosition", "AbsoluteSize" }, false)
		end
		if kids[2] then
			W(kids[2], "k2", { "AbsolutePosition" }, false)
		end
		return { sg = sg, f = f, l = l, kids = kids, cleanup = function()
			sg:Destroy()
			f:Destroy()
		end }
	end
end
local function finalL(x)
	local s = "cS=" .. fmt(x.l.AbsoluteContentSize)
	if x.l:IsA("UIGridLayout") then
		s = s .. " gS=" .. fmt(x.l.AbsoluteCellSize) .. " gN=" .. fmt(x.l.AbsoluteCellCount)
	end
	return s
end
local ROW = UDim2.fromOffset(10, 30)
case("L01.listAdd", lay(), function(x)
	newFrame(x.f, ROW)
end, { final = finalL })
case("L02.listAdd3", lay(), function(x)
	for _ = 1, 3 do
		newFrame(x.f, ROW)
	end
end, { final = finalL })
case("L03.listAddRead", lay(), function(x)
	newFrame(x.f, ROW)
end, { read = function(x)
	ev("v=" .. fmt(x.l.AbsoluteContentSize))
end, final = finalL })
case("L04.listKidResize", lay(), function(x)
	x.kids[1].Size = UDim2.fromOffset(10, 50)
end, { final = finalL })
case("L05.listPadding", lay(nil, 2), function(x)
	x.l.Padding = UDim.new(0, 8)
end, { final = finalL })
case("L06.listRemove", lay(nil, 2), function(x)
	x.kids[2].Parent = nil
end, { final = finalL })
case("L07.listKidHidden", lay(nil, 2), function(x)
	x.kids[2].Visible = false
end, { final = finalL })
case("L08.listParentResizeScaleKids", lay(nil, 2, nil, UDim2.fromScale(0.5, 0.25)), function(x)
	x.f.Size = UDim2.fromOffset(300, 300)
end, { final = finalL })
case("L09.listInsertFirst", lay(nil, 2, { SortOrder = Enum.SortOrder.LayoutOrder }), function(x)
	local n = newFrame(nil, ROW)
	n.LayoutOrder = -1
	n.Parent = x.f
end, { final = finalL })
case("L10.listDirection", lay(nil, 2), function(x)
	x.l.FillDirection = Enum.FillDirection.Horizontal
end, { final = finalL })
case("L11.layoutAdded", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(200, 200), UDim2.fromOffset(10, 20))
	local k1 = newFrame(f, UDim2.fromOffset(10, 20))
	newFrame(f, ROW)
	local l = Instance.new("UIListLayout")
	W(l, "l", { "AbsoluteContentSize" })
	W(k1, "k1", { "AbsolutePosition" }, false)
	return { sg = sg, f = f, l = l, cleanup = function()
		sg:Destroy()
		l:Destroy()
	end }
end, function(x)
	x.l.Parent = x.f
end, { final = finalL })
case("L12.listFirstParent", lay(nil, 2, nil, nil, true), function(x)
	x.f.Parent = x.sg
end, { final = finalL })
case("L13.listWhileDisabled", lay(), function(x)
	x.sg.Enabled = false
	frames(3)
	ev("!AD")
	newFrame(x.f, ROW)
	frames(6)
	ev("!EN")
	x.sg.Enabled = true
end, { final = finalL })
case("L14.gridAdd", lay("UIGridLayout", 1, { CellSize = UDim2.fromOffset(50, 50) }), function(x)
	newFrame(x.f)
end, { final = finalL })
case("L15.gridCellSize", lay("UIGridLayout", 2, { CellSize = UDim2.fromOffset(50, 50) }), function(x)
	x.l.CellSize = UDim2.fromOffset(60, 40)
end, { final = finalL })
case("L16.gridParentResize", lay("UIGridLayout", 5, { CellSize = UDim2.fromOffset(50, 50) }), function(x)
	x.f.Size = UDim2.fromOffset(120, 200)
end, { final = finalL })
case("L17.pageAdd", lay("UIPageLayout", 2), function(x)
	newFrame(x.f)
end, { final = finalL })
case("L18.tableAddRow", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(300, 300), UDim2.fromOffset(10, 20))
	local l = Instance.new("UITableLayout")
	l.Parent = f
	for _ = 1, 2 do
		local row = newFrame(f, UDim2.fromOffset(100, 20))
		newFrame(row, UDim2.fromOffset(40, 20))
		newFrame(row, UDim2.fromOffset(40, 20))
	end
	W(l, "l", { "AbsoluteContentSize" })
	return { sg = sg, f = f, l = l, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	local row = newFrame(nil, UDim2.fromOffset(100, 20))
	newFrame(row, UDim2.fromOffset(40, 20))
	newFrame(row, UDim2.fromOffset(40, 20))
	row.Parent = x.f
end, { final = finalL })

-- K: ScrollingFrame.
local function scr(props, unparented, extra)
	return function()
		local sg = newGui()
		local s = Instance.new("ScrollingFrame")
		s.Size = UDim2.fromOffset(100, 100)
		s.Position = UDim2.fromOffset(10, 20)
		s.CanvasSize = UDim2.fromOffset(0, 300)
		if props then
			for k, v in props do
				s[k] = v
			end
		end
		if extra then
			extra(s)
		end
		if not unparented then
			s.Parent = sg
		end
		W(s, "s", { "AbsoluteCanvasSize", "AbsoluteWindowSize", "CanvasPosition", "AbsoluteSize" })
		return { sg = sg, s = s, cleanup = function()
			sg:Destroy()
			s:Destroy()
		end }
	end
end
local function finalK(x)
	return "kS=" .. fmt(x.s.AbsoluteCanvasSize) .. " wS=" .. fmt(x.s.AbsoluteWindowSize) .. " kP=" .. fmt(x.s.CanvasPosition)
end
case("K01.canvasSize", scr(), function(x)
	x.s.CanvasSize = UDim2.fromOffset(0, 500)
end, { final = finalK })
case("K02.canvasSizeRead", scr(), function(x)
	x.s.CanvasSize = UDim2.fromOffset(0, 500)
end, { read = function(x)
	ev("v=" .. fmt(x.s.AbsoluteCanvasSize))
end, final = finalK })
case("K03.sizeWithScaleCanvas", scr({ CanvasSize = UDim2.fromScale(0, 2) }), function(x)
	x.s.Size = UDim2.fromOffset(150, 150)
end, { final = finalK })
case("K04.scrollBarThickness", scr(), function(x)
	x.s.ScrollBarThickness = 30
end, { final = finalK })
case("K05.canvasGrowsPastWindow", scr({ CanvasSize = UDim2.fromOffset(0, 50) }), function(x)
	x.s.CanvasSize = UDim2.fromOffset(0, 300)
end, { final = finalK })
case("K06.autoCanvas", scr({ AutomaticCanvasSize = Enum.AutomaticSize.Y, CanvasSize = UDim2.fromOffset(0, 0) }, false, function(s)
	Instance.new("UIListLayout").Parent = s
	newFrame(s, UDim2.fromOffset(10, 50))
end), function(x)
	newFrame(x.s, UDim2.fromOffset(10, 200))
end, { final = finalK })
case("K07.shrinkClampsPosition", scr(), function(x)
	x.s.CanvasPosition = Vector2.new(0, 200)
	frames(3)
	ev("!SH")
	x.s.CanvasSize = UDim2.fromOffset(0, 150)
end, { final = finalK })
case("K08.firstParent", scr(nil, true), function(x)
	x.s.Parent = x.sg
end, { final = finalK })

-- C: the camera viewport (CurrentCamera swapped to a new camera and back).
local VF = { ViewportSize = true, FieldOfView = true, DiagonalFieldOfView = true, MaxAxisFieldOfView = true }
local function cams(readNow)
	return function()
		local old = workspace.CurrentCamera
		local cam = Instance.new("Camera")
		cam.Name = "AbsProbeCam"
		ev("new=" .. fmt(cam.ViewportSize))
		cam.Parent = workspace
		ev("parented=" .. fmt(cam.ViewportSize) .. " old=" .. fmt(old.ViewportSize))
		W(cam, "n", { "ViewportSize" }, VF)
		W(old, "o", { "ViewportSize" }, VF)
		return { old = old, cam = cam, readNow = readNow, cleanup = function()
			if workspace.CurrentCamera ~= old then
				workspace.CurrentCamera = old
			end
			cam:Destroy()
		end }
	end
end
local function swap(x)
	workspace.CurrentCamera = x.cam
	if x.readNow then
		ev("now=" .. fmt(x.cam.ViewportSize) .. "/" .. fmt(x.old.ViewportSize))
	end
	frames(6)
	ev("!BK")
	workspace.CurrentCamera = x.old
	if x.readNow then
		ev("now=" .. fmt(x.cam.ViewportSize) .. "/" .. fmt(x.old.ViewportSize))
	end
end
local function finalC(x)
	return "new=" .. fmt(x.cam.ViewportSize) .. " old=" .. fmt(x.old.ViewportSize) .. " cur=" .. tostring(workspace.CurrentCamera == x.old)
end
case("C01.cameraSwap", cams(false), swap, { final = finalC })
case("C02.cameraSwapRead", cams(true), swap, { final = finalC })

-- X: the topbar hidden and shown again through SetCore (every ScreenGui that respects the inset moves).
case("X01.topbarOffOn", base(), function(x)
	local ok, e = pcall(function()
		StarterGui:SetCore("TopbarEnabled", false)
	end)
	ev("set=" .. tostring(ok) .. (ok and "" or (":" .. fmt(e))))
	ev("inset=" .. (function()
		local a = GuiService:GetGuiInset()
		return fmt(a)
	end)())
	frames(8)
	ev("!ON")
	pcall(function()
		StarterGui:SetCore("TopbarEnabled", true)
	end)
end, { frames = 8, final = function(x)
	return "g=" .. rect(x.sg) .. " " .. finalBase(x)
end })

ALIVE = false
emit("DONE")
