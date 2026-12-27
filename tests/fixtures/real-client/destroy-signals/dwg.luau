-- dwg: what dw leaves open. (1) Garbage collection of threads in WaitForChild on live, unparented and
-- destroyed instances (weak-valued table, forced cycles). (2) What a thread resumed inside a Destroy
-- (Immediate place) may do to the Destroy still running: Destroy it again, move a child out, add a
-- child, clear the parent. Ground-truth probe for the real 0.751 client (Mac executor) and for Rove.
-- Rules (real-oracle): no :Connect anywhere, only :Wait() in spawned threads; every wait the probe
-- depends on is bounded; writefile after every case; DONE last. Only instances this probe makes are
-- touched. Output format: see dw.luau.
local NAME = "dwg.txt"
local out = {}
local function emit(s)
	out[#out + 1] = s
	pcall(writefile, NAME, table.concat(out, "\n"))
end

local Players = game:GetService("Players")
local RS = game:GetService("ReplicatedStorage")
local Debris = game:GetService("Debris")
local TweenService = game:GetService("TweenService")
local lp = Players.LocalPlayer

local LBL = setmetatable({}, { __mode = "k" })
local function lab(inst, name)
	LBL[inst] = name
	return inst
end
local function clean(s)
	return (string.gsub(tostring(s), "%s+", "_"))
end
local function d(v)
	local t = typeof(v)
	if t == "Instance" then
		local l = LBL[v]
		if l then
			return l
		end
		local ok, s = pcall(function()
			return v.ClassName .. ":" .. v.Name
		end)
		return "<" .. (ok and clean(s) or "?") .. ">"
	elseif t == "nil" then
		return "nil"
	elseif t == "string" then
		return "'" .. clean(v) .. "'"
	elseif t == "number" then
		return string.format("%g", v)
	elseif t == "boolean" then
		return tostring(v)
	elseif t == "EnumItem" then
		return (string.gsub(tostring(v), "^Enum%.", ""))
	end
	return t
end
local function dargs(r)
	local p = {}
	for i = 1, r.n do
		p[i] = d(r[i])
	end
	return "(" .. table.concat(p, ",") .. ")"
end

local CASE = 0
local LOG = nil
local NLOG = 0
local function ev(tok, gen)
	if gen and gen ~= CASE then
		tok = "<" .. gen .. ">" .. tok
	end
	if LOG and NLOG < 600 then
		NLOG += 1
		LOG[NLOG] = tok
	end
end
local TH = {}
local function safe(f)
	if not f then
		return ""
	end
	local ok, s = pcall(f)
	return "@" .. (ok and tostring(s) or "E")
end
local function W(tag, sig, snap)
	local gen = CASE
	local th = task.spawn(function()
		local r = table.pack(sig:Wait())
		ev(tag .. dargs(r) .. safe(snap), gen)
	end)
	TH[#TH + 1] = { tag, th }
	return th
end
local function WL(tag, sig, max, snap)
	local gen = CASE
	local th = task.spawn(function()
		for i = 1, max do
			local r = table.pack(sig:Wait())
			ev(tag .. i .. dargs(r) .. safe(snap), gen)
		end
	end)
	TH[#TH + 1] = { tag, th }
	return th
end
local function getsig(inst, spec)
	local kind, rest = string.match(spec, "^(%u):(.+)$")
	if kind == "P" then
		return inst:GetPropertyChangedSignal(rest)
	elseif kind == "A" then
		return inst:GetAttributeChangedSignal(rest)
	end
	return inst[spec]
end
local function waiters(list, snap, loopMax)
	for _, w in list do
		local ok, s = pcall(getsig, w[2], w[3])
		if ok and s then
			if loopMax then
				WL(w[1], s, loopMax, snap)
			else
				W(w[1], s, snap)
			end
		else
			ev(w[1] .. "!nosig:" .. clean(s))
		end
	end
end
local function sts()
	local o = {}
	for _, e in TH do
		o[#o + 1] = e[1] .. "=" .. string.sub(coroutine.status(e[2]), 1, 1)
	end
	return table.concat(o, " ")
end
local function frames(n, tagged)
	for i = 1, n do
		task.wait()
		if tagged then
			ev("w" .. i)
		end
	end
end

-- Signal mode, as abs5 measures it.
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
	return (a and "immediate" or "deferred") .. "/" .. (b and "immediate" or "deferred")
end

local function case(name, o)
	CASE += 1
	LOG, NLOG, TH = {}, 0, {}
	local x
	local ok, err = pcall(function()
		x = o.setup()
		frames(2)
		if o.wait then
			o.wait(x)
		end
		frames(2)
		ev("!SET")
		o.act(x)
		ev("!END")
		task.defer(function()
			ev("!DEF")
		end)
		frames(o.frames or 5, true)
		if o.act2 then
			ev("st1[" .. sts() .. "]")
			ev("!P2")
			o.act2(x)
			ev("!P2E")
			task.defer(function()
				ev("!DEF2")
			end)
			frames(o.frames2 or 5, true)
		end
	end)
	local log = table.concat(LOG or {}, " ")
	LOG = nil
	local fin = ""
	if ok and o.final then
		local okf, s = pcall(o.final, x)
		fin = okf and tostring(s) or ("finalERR:" .. clean(s))
	end
	emit(name .. (ok and "=ok" or ("=ERR " .. clean(err))) .. " " .. fin .. " | " .. log .. " || st[" .. sts() .. "]")
	if x and x.cleanup then
		pcall(x.cleanup)
	end
end

-- Full GC cycles without collectgarbage("collect") (a real client refuses it): allocate garbage
-- until a fresh weak sentinel is cleared, three times in a row.
local GCW = setmetatable({}, { __mode = "v" })
local function fullGC(maxSec)
	local t0 = os.clock()
	local cycles = 0
	for _ = 1, 3 do
		GCW.sentinel = {}
		while GCW.sentinel ~= nil and os.clock() - t0 < maxSec do
			for _ = 1, 48 do
				local _ = table.create(4096, 0)
			end
			task.wait()
		end
		if GCW.sentinel ~= nil then
			break
		end
		cycles += 1
	end
	return cycles, os.clock() - t0
end


local Players = game:GetService("Players")
local RS = game:GetService("ReplicatedStorage")
local Debris = game:GetService("Debris")
local lp = Players.LocalPlayer

local exec = "?"
pcall(function()
	exec = clean((identifyexecutor()))
end)
emit(string.format("HEADER exec=%s place=%d mode=%s", exec, game.PlaceId, detectMode()))

-- K (Folder, in ReplicatedStorage) > X (Part, attribute a=1) > { C (Folder) > G (Folder), B (BindableEvent) }
local function tree(parentK)
	local K = lab(Instance.new("Folder"), "K")
	K.Name = "DwK" .. CASE
	local X = lab(Instance.new("Part"), "X")
	X.Name = "X"
	X.Anchored = true
	X.CanCollide = false
	X:SetAttribute("a", 1)
	local C = lab(Instance.new("Folder"), "C")
	C.Name = "C"
	local G = lab(Instance.new("Folder"), "G")
	G.Name = "G"
	local B = lab(Instance.new("BindableEvent"), "B")
	B.Name = "B"
	G.Parent = C
	C.Parent = X
	B.Parent = X
	X.Parent = K
	if parentK ~= false then
		K.Parent = parentK or RS
	end
	local x = { K = K, X = X, C = C, G = G, B = B }
	-- snapshot: X.Parent/C.Parent/G.Parent/B.Parent/#X children/#C children
	x.S = function()
		return d(X.Parent) .. "/" .. d(C.Parent) .. "/" .. d(G.Parent) .. "/" .. d(B.Parent) .. "/" .. #X:GetChildren() .. "/" .. #C:GetChildren()
	end
	x.cleanup = function()
		K:Destroy()
	end
	return x
end

local function count(tag, sig, max)
	local gen = CASE
	local th = task.spawn(function()
		for i = 1, max do
			local r = table.pack(sig:Wait())
			ev(tag .. i .. dargs(r), gen)
		end
	end)
	TH[#TH + 1] = { tag, th }
end
local function locked(inst)
	local f = Instance.new("Folder")
	local ok, e = pcall(function()
		inst.Parent = f
	end)
	if ok then
		inst.Parent = nil
		f:Destroy()
		return "free"
	end
	f:Destroy()
	return string.find(tostring(e), "locked", 1, true) and "locked" or ("err:" .. clean(e))
end

-- (2) A thread resumed inside the Destroy acts on it.
case("R01.destroyAgainInDestroying", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("XDe", x.X, "Destroying", 4)
		count("CDe", x.C, "Destroying", 4)
		count("KCR", x.K, "ChildRemoved", 4)
		local gen = CASE
		TH[#TH + 1] = { "re", task.spawn(function()
			x.X.Destroying:Wait()
			ev("re@" .. x.S(), gen)
			local ok, e = pcall(function()
				x.X:Destroy()
			end)
			ev("again=" .. tostring(ok) .. (ok and "" or (":" .. clean(e))) .. "@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		return x.S() .. "/" .. locked(x.C) .. "/" .. locked(x.G)
	end,
})
case("R02.moveChildOutInDestroying", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("CDe", x.C, "Destroying", 2)
		count("GDe", x.G, "Destroying", 2)
		count("CAC", x.C, "AncestryChanged", 4)
		local gen = CASE
		TH[#TH + 1] = { "mv", task.spawn(function()
			x.X.Destroying:Wait()
			local ok, e = pcall(function()
				x.C.Parent = x.K
			end)
			ev("move=" .. tostring(ok) .. (ok and "" or (":" .. clean(e))) .. "@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		return x.S() .. "/" .. d(x.C.Parent) .. "/" .. locked(x.C) .. "/" .. locked(x.G)
	end,
})
case("R03.addChildInDestroying", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("XCR", x.X, "ChildRemoved", 6)
		local gen = CASE
		TH[#TH + 1] = { "ad", task.spawn(function()
			x.X.Destroying:Wait()
			local n = lab(Instance.new("Folder"), "N")
			x.N = n
			count("NDe", n, "Destroying", 2)
			n.Parent = x.X
			ev("add@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		return x.S() .. "/" .. d(x.N and x.N.Parent) .. "/" .. (x.N and locked(x.N) or "?")
	end,
})
case("R04.addChildInChildRemoved", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("XCR", x.X, "ChildRemoved", 6)
		local gen = CASE
		TH[#TH + 1] = { "ar", task.spawn(function()
			local c = x.X.ChildRemoved:Wait()
			local n = lab(Instance.new("Folder"), "N")
			x.N = n
			count("NDe", n, "Destroying", 2)
			n.Parent = x.X
			ev("add:" .. d(c) .. "@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		return x.S() .. "/" .. d(x.N and x.N.Parent) .. "/" .. (x.N and locked(x.N) or "?")
	end,
})
case("R05.addChildDuringClearAllChildren", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("KCR", x.K, "ChildRemoved", 6)
		local gen = CASE
		TH[#TH + 1] = { "kc", task.spawn(function()
			local c = x.K.ChildRemoved:Wait()
			local n = lab(Instance.new("Folder"), "N")
			x.N = n
			count("NDe", n, "Destroying", 2)
			n.Parent = x.K
			ev("add:" .. d(c) .. "@" .. #x.K:GetChildren(), gen)
		end) }
	end,
	act = function(x)
		local m = lab(Instance.new("Folder"), "M")
		m.Parent = x.K
		x.K:ClearAllChildren()
	end,
	final = function(x)
		return #x.K:GetChildren() .. "/" .. d(x.N and x.N.Parent) .. "/" .. (x.N and locked(x.N) or "?")
	end,
})
case("R06.destroyChildInDestroying", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("CDe", x.C, "Destroying", 3)
		count("GDe", x.G, "Destroying", 3)
		count("XCR", x.X, "ChildRemoved", 4)
		local gen = CASE
		TH[#TH + 1] = { "dc", task.spawn(function()
			x.X.Destroying:Wait()
			x.C:Destroy()
			ev("dc@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		return x.S()
	end,
})
case("R07.parentWriteInDestroying", {
	setup = function()
		return tree()
	end,
	wait = function(x)
		count("KCR", x.K, "ChildRemoved", 3)
		count("XAC", x.X, "AncestryChanged", 3)
		local gen = CASE
		TH[#TH + 1] = { "pw", task.spawn(function()
			x.X.Destroying:Wait()
			local f = lab(Instance.new("Folder"), "F")
			f.Parent = RS
			x.F = f
			local ok, e = pcall(function()
				x.X.Parent = f
			end)
			ev("pw=" .. tostring(ok) .. (ok and "" or (":" .. clean(e))) .. "@" .. x.S(), gen)
		end) }
	end,
	act = function(x)
		x.X:Destroy()
	end,
	final = function(x)
		local r = x.S()
		if x.F then
			r = r .. "/" .. #x.F:GetChildren()
			x.F:Destroy()
		end
		return r
	end,
})

-- (1) Garbage collection of WaitForChild threads.
local weak = setmetatable({}, { __mode = "v" })
local order = {}
local function reg(tag, obj)
	weak[tag] = obj
	order[#order + 1] = tag
end
local function mk(tag, fn)
	local ok, e = pcall(fn)
	if not ok then
		emit("GCERR " .. tag .. " " .. clean(e))
	end
end
local function wfc(f, name, timeout)
	return task.spawn(function()
		local keep = f
		if timeout then
			f:WaitForChild(name, timeout)
		else
			f:WaitForChild(name)
		end
		keep.Name = "x"
	end)
end
mk("W01", function()
	local f = Instance.new("Folder")
	f.Name = "DwgW01"
	f.Parent = RS
	reg("W01.liveInDataModel.waiter", wfc(f, "Nope"))
	reg("W01.liveInDataModel.folder", f)
end)
mk("W02", function()
	local f = Instance.new("Folder")
	reg("W02.unparented.waiter", wfc(f, "Nope"))
	reg("W02.unparented.folder", f)
end)
mk("W03", function()
	local f = Instance.new("Folder")
	local c = Instance.new("Folder")
	c.Parent = f
	f.Parent = RS
	local th = wfc(f, "Nope")
	f:Destroy()
	reg("W03.destroyedAfterWait.waiter", th)
	reg("W03.destroyedAfterWait.folder", f)
	reg("W03.destroyedAfterWait.child", c)
end)
mk("W04", function()
	local f = Instance.new("Folder")
	f.Parent = RS
	f:Destroy()
	reg("W04.waitAfterDestroy.waiter", wfc(f, "Nope"))
	reg("W04.waitAfterDestroy.folder", f)
end)
mk("W05", function()
	local f = Instance.new("Folder")
	f.Parent = RS
	local th = wfc(f, "Nope", 1000)
	f:Destroy()
	reg("W05.destroyedTimeout1000.waiter", th)
	reg("W05.destroyedTimeout1000.folder", f)
end)
mk("W06", function()
	local a = Instance.new("Folder")
	local leaf = Instance.new("Folder")
	leaf.Parent = a
	a.Parent = RS
	local th = wfc(leaf, "Nope")
	a:Destroy()
	reg("W06.descendantOfDestroyed.waiter", th)
	reg("W06.descendantOfDestroyed.leaf", leaf)
	reg("W06.descendantOfDestroyed.root", a)
end)
mk("W07", function()
	local f = Instance.new("Folder")
	f.Parent = RS
	local th = wfc(f, "Nope")
	f.Parent = nil
	reg("W07.unparentedAfterWait.waiter", th)
	reg("W07.unparentedAfterWait.folder", f)
end)
task.wait()
local function report()
	local o = {}
	for _, tag in order do
		local v = weak[tag]
		if v == nil then
			o[#o + 1] = tag .. "=-"
		elseif type(v) == "thread" then
			o[#o + 1] = tag .. "=+" .. string.sub(coroutine.status(v), 1, 1)
		else
			o[#o + 1] = tag .. "=+"
		end
	end
	return table.concat(o, " ")
end
emit("WGC0 before " .. report())
local cyc, secs = fullGC(40)
emit(string.format("WGC1 cycles=%d secs=%.1f ", cyc, secs) .. report())
local okb, eb = pcall(function()
	local function bulk(kind, n)
		local w = setmetatable({}, { __mode = "v" })
		local list = {}
		for i = 1, n do
			local f = Instance.new("Folder")
			for _ = 1, 4 do
				Instance.new("Folder").Parent = f
			end
			f.Parent = RS
			w[i] = wfc(f, "Nope")
			w[n + i] = f
			list[i] = f
		end
		for i = 1, n do
			if kind == "destroy" then
				list[i]:Destroy()
			else
				list[i].Parent = nil
			end
		end
		return w
	end
	local function cnt(w, a, b)
		local c = 0
		for i = a, b do
			if w[i] ~= nil then
				c += 1
			end
		end
		return c
	end
	local wd = bulk("destroy", 300)
	local wu = bulk("unparent", 300)
	local cyc3, secs3 = fullGC(40)
	emit(string.format("WGCBULK cycles=%d secs=%.1f destroyed: threads %d/300 folders %d/300 | unparented: threads %d/300 folders %d/300",
		cyc3, secs3, cnt(wd, 1, 300), cnt(wd, 301, 600), cnt(wu, 1, 300), cnt(wu, 301, 600)))
end)
if not okb then
	emit("WGCBULK ERR " .. clean(eb))
end
emit("DONE")
