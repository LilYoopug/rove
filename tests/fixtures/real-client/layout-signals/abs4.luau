-- abs4: values and baselines left open by abs1-abs3 (hidden list items, pages, empty Legacy text,
-- what a read lays out, when a watch connected late starts from)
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
local NAME = "abs4.txt"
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

-- Q: values (no signals): empty text by font and size, a hidden list item, pages.
case("Q01.emptyText", function()
	local sg = newGui()
	local a = Instance.new("TextLabel")
	a.Size = UDim2.fromOffset(200, 50)
	a.Text = ""
	a.Parent = sg
	local b = Instance.new("TextLabel")
	b.Size = UDim2.fromOffset(200, 50)
	b.Text = ""
	b.TextSize = 14
	b.Parent = sg
	local c = Instance.new("TextButton")
	c.Size = UDim2.fromOffset(200, 50)
	c.Text = ""
	c.TextSize = 14
	c.Parent = sg
	local d = Instance.new("TextLabel")
	d.Size = UDim2.fromOffset(200, 50)
	d.Text = ""
	d.TextSize = 14
	d.Font = Enum.Font.SourceSans
	d.Parent = sg
	local e = Instance.new("TextLabel")
	e.Size = UDim2.fromOffset(200, 50)
	e.Text = "x"
	e.Parent = sg
	local g = Instance.new("TextLabel")
	g.Size = UDim2.fromOffset(200, 50)
	g.Text = ""
	g.TextSize = 14
	g.LineHeight = 2
	g.Parent = sg
	return { sg = sg, a = a, b = b, c = c, d = d, e = e, g = g, cleanup = function()
		sg:Destroy()
	end }
end, function() end, { final = function(x)
	return vals({ { x.a, "TextBounds", "legacy8" }, { x.b, "TextBounds", "legacy14" }, { x.c, "TextBounds", "button14" },
		{ x.d, "TextBounds", "sans14" }, { x.e, "TextBounds", "legacy8x" }, { x.g, "TextBounds", "legacy14lh2" },
		{ x.a, "TextSize", "ts" }, { x.a, "Font", "font" } })
end })

local function listCase(class, n, props)
	return function()
		local sg = newGui()
		local f = newFrame(sg, UDim2.fromOffset(200, 200), UDim2.fromOffset(10, 20))
		local l = Instance.new(class)
		for k, v in props or {} do
			l[k] = v
		end
		l.Parent = f
		local kids = {}
		for i = 1, n do
			kids[i] = newFrame(f, UDim2.fromOffset(10, 20))
			kids[i].Name = "K" .. i
		end
		return { sg = sg, f = f, l = l, kids = kids, cleanup = function()
			sg:Destroy()
		end }
	end
end
case("Q02.hiddenListItem", listCase("UIListLayout", 2), function(x)
	ev("before=" .. rect(x.kids[2]))
	x.kids[2].Visible = false
	ev("hidden=" .. rect(x.kids[2]))
	frames(3)
	ev("later=" .. rect(x.kids[2]))
	x.kids[2].Size = UDim2.fromOffset(30, 30)
	ev("resized=" .. rect(x.kids[2]))
	x.kids[2].Visible = true
	ev("shown=" .. rect(x.kids[2]))
end)
case("Q03.hiddenListItemNeverRead", listCase("UIListLayout", 2), function(x)
	x.kids[2].Visible = false
	frames(3)
	ev("later=" .. rect(x.kids[2]))
end)
case("Q04.pagesAdd", listCase("UIPageLayout", 2), function(x)
	ev("before=" .. rect(x.kids[1]) .. " " .. rect(x.kids[2]) .. " cur=" .. tostring(x.l.CurrentPage))
	local k3 = newFrame(x.f)
	k3.Name = "K3"
	ev("added=" .. rect(x.kids[1]) .. " " .. rect(x.kids[2]) .. " " .. rect(k3) .. " cur=" .. tostring(x.l.CurrentPage))
	frames(3)
	ev("later=" .. rect(x.kids[1]) .. " " .. rect(x.kids[2]) .. " " .. rect(k3) .. " cur=" .. tostring(x.l.CurrentPage)
		.. " cS=" .. fmt(x.l.AbsoluteContentSize))
end)
case("Q05.pagesAddNoRead", listCase("UIPageLayout", 2), function(x)
	local k3 = newFrame(x.f)
	k3.Name = "K3"
	frames(3)
	ev("later=" .. rect(x.kids[1]) .. " " .. rect(x.kids[2]) .. " " .. rect(k3) .. " cur=" .. tostring(x.l.CurrentPage))
end)

-- B: where a watch connected after the object was made starts from.
case("B01.connectInShown", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	W(x.f, "f", GB)
	frames(3)
	ev("!SZ")
	x.f.Size = UDim2.fromOffset(120, 50)
end)
case("B02.connectInDisabledThenEnable", function()
	local sg = newGui({ Enabled = false })
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	W(x.f, "f", GB)
	frames(3)
	ev("!EN")
	x.sg.Enabled = true
end)
case("B03.connectInDisabledShownBefore", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.sg.Enabled = false
	frames(3)
	W(x.f, "f", GB)
	frames(3)
	ev("!EN")
	x.sg.Enabled = true
end)
case("B04.connectUnparentedOldThenParent", function()
	local sg = newGui()
	local f = newFrame(nil, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
		f:Destroy()
	end }
end, function(x)
	W(x.f, "f", GB)
	frames(3)
	ev("!PA")
	x.f.Parent = x.sg
end)
case("B05.connectAfterUnparentThenBack", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
		f:Destroy()
	end }
end, function(x)
	x.f.Parent = nil
	frames(3)
	W(x.f, "f", GB)
	frames(3)
	ev("!PA")
	x.f.Parent = x.sg
end)
case("B06.connectAfterParentSameFrame", function()
	local sg = newGui()
	local f = newFrame(nil, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
		f:Destroy()
	end }
end, function(x)
	x.f.Parent = x.sg
	W(x.f, "f", GB)
end)
case("B07.connectAfterParentAndRead", function()
	local sg = newGui()
	local f = newFrame(nil, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
		f:Destroy()
	end }
end, function(x)
	x.f.Parent = x.sg
	ev("v=" .. rect(x.f))
	W(x.f, "f", GB)
end)
case("B08.connectAfterWrite", function()
	local sg = newGui()
	local f = newFrame(sg, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	return { sg = sg, f = f, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.f.Size = UDim2.fromOffset(150, 50)
	W(x.f, "f", GB)
end)

-- R: a read in one ScreenGui, a change in another.
case("R07.readOtherGui", function()
	local a = newGui()
	local fa = newFrame(a, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	local b = newGui()
	local fb = newFrame(b, UDim2.fromOffset(100, 50), UDim2.fromOffset(10, 20))
	W(fa, "fa", { "AbsoluteSize" }, false)
	W(fb, "fb", { "AbsoluteSize" }, false)
	return { a = a, b = b, fa = fa, fb = fb, cleanup = function()
		a:Destroy()
		b:Destroy()
	end }
end, function(x)
	x.fb.Size = BIG
	x.fa.Size = UDim2.fromOffset(120, 50)
	ev("v=" .. fmt(x.fa.AbsoluteSize))
end)

-- T: a TextBox whose text stops fitting when written.
case("T19.boxStopsFitting", function()
	local sg = newGui()
	local t = Instance.new("TextBox")
	t.Size = UDim2.fromOffset(60, 20)
	t.Font = Enum.Font.SourceSans
	t.TextSize = 14
	t.Text = "Hi"
	t.Parent = sg
	W(t, "t", { "TextBounds", "TextFits" }, false)
	return { sg = sg, t = t, cleanup = function()
		sg:Destroy()
	end }
end, function(x)
	x.t.Text = "Hello world this is long"
end, { final = function(x)
	return "tB=" .. fmt(x.t.TextBounds) .. " tF=" .. fmt(x.t.TextFits)
end })

ALIVE = false
emit("DONE")
