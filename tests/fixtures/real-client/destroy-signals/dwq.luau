-- dwq: waiters on server instances that the server removes (replicated deletes): what resumes, destroyed or not.
-- signals. Ground-truth probe for the real 0.751 client (Mac executor) and for Rove.
-- Rules (real-oracle): no :Connect anywhere (it crashes the Mac executor), only :Wait() in spawned
-- threads; every wait the probe itself depends on is bounded; writefile after every case; DONE last.
-- Only instances this probe makes are touched, except the character section (it kills the local
-- character once and waits for the respawn).
--
-- Output: one line per case:
--   <case>=ok <final values> | <tokens in order of happening> || st[<waiter>=<status> ...]
-- tokens: !SET the action begins, !END the line after the action, !DEF a task.defer queued right
--   after !END, w<n> the probe's n-th task.wait() after the action returned; !P2/!P2E/!DEF2 the same
--   for a second action; st1[...] statuses before the second action.
--   <tag>(<args>)@<snapshot>   a thread waiting with :Wait() resumed with <args> (n = how many
--   values it got; '' none). <tag><i>(...) is the i-th resumption of a looping waiter.
--   <g>tag  a waiter from case g resumed during a later case.
-- statuses: s suspended (still waiting), d dead (resumed and finished), r running, n normal.
local NAME = "dwq.txt"
local SECTIONS = { q = true }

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

local exec = "?"
pcall(function()
	exec = clean((identifyexecutor()))
end)
local mode = detectMode()
local cdb = "?"
pcall(function()
	cdb = tostring(workspace.PlayerCharacterDestroyBehavior)
end)
local gcc = pcall(collectgarbage, "collect")
emit(string.format("HEADER exec=%s place=%d mode=%s charDestroy=%s respawn=%s autoload=%s gcCollect=%s",
	exec, game.PlaceId, mode, clean(cdb), tostring(Players.RespawnTime), tostring(Players.CharacterAutoLoads), tostring(gcc)))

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
local function treeWaiters(x)
	local X, C, G, B, K = x.X, x.C, x.G, x.B, x.K
	return {
		{ "xDe", X, "Destroying" }, { "xCh", X, "Changed" }, { "xPa", X, "P:Parent" }, { "xNm", X, "P:Name" },
		{ "xAC", X, "AncestryChanged" }, { "xCA", X, "ChildAdded" }, { "xCR", X, "ChildRemoved" },
		{ "xDA", X, "DescendantAdded" }, { "xDR", X, "DescendantRemoving" }, { "xAt", X, "AttributeChanged" },
		{ "xAa", X, "A:a" },
		{ "cDe", C, "Destroying" }, { "cCh", C, "Changed" }, { "cPa", C, "P:Parent" }, { "cNm", C, "P:Name" },
		{ "cAC", C, "AncestryChanged" }, { "cCR", C, "ChildRemoved" }, { "cDR", C, "DescendantRemoving" },
		{ "gDe", G, "Destroying" }, { "gCh", G, "Changed" }, { "gPa", G, "P:Parent" }, { "gAC", G, "AncestryChanged" },
		{ "bEv", B, "Event" }, { "bDe", B, "Destroying" }, { "bAC", B, "AncestryChanged" },
		{ "kCR", K, "ChildRemoved" }, { "kDR", K, "DescendantRemoving" }, { "kCh", K, "Changed" }, { "kCA", K, "ChildAdded" },
	}
end
-- Touched waiters first: a Touched connection makes a TouchInterest child (ChildAdded fires).
local function treeWait(x)
	waiters({ { "xTo", x.X, "Touched" }, { "xTE", x.X, "TouchEnded" } }, x.S)
	frames(2)
	waiters(treeWaiters(x), x.S)
end
local function treeLoops(x)
	local X, C, G, B, K = x.X, x.C, x.G, x.B, x.K
	return {
		{ "XDe", X, "Destroying" }, { "XCh", X, "Changed" }, { "XAC", X, "AncestryChanged" }, { "XCR", X, "ChildRemoved" },
		{ "XDR", X, "DescendantRemoving" },
		{ "CDe", C, "Destroying" }, { "CCh", C, "Changed" }, { "CAC", C, "AncestryChanged" }, { "CCR", C, "ChildRemoved" },
		{ "CDR", C, "DescendantRemoving" },
		{ "GDe", G, "Destroying" }, { "GCh", G, "Changed" }, { "GAC", G, "AncestryChanged" },
		{ "BDe", B, "Destroying" }, { "BAC", B, "AncestryChanged" }, { "BCh", B, "Changed" },
		{ "KCR", K, "ChildRemoved" }, { "KDR", K, "DescendantRemoving" }, { "KCh", K, "Changed" },
	}
end


local function lockState(inst)
	if inst.Parent ~= nil then
		return "parented"
	end
	local ok, e = pcall(function()
		inst.Parent = nil
	end)
	if ok then
		return "free"
	end
	return string.find(tostring(e), "locked", 1, true) and "locked" or ("err:" .. clean(e))
end
if SECTIONS.q then
	local CAP = 12000
	local entries = {}
	local skip = lp.Character
	local okc, ec = pcall(function()
		for _, inst in workspace:GetDescendants() do
			if #entries >= CAP then
				break
			end
			if not (skip and inst:IsDescendantOf(skip)) and not inst:IsA("Terrain") and not inst:IsA("Camera") then
				local e = { inst = inst, cls = inst.ClassName }
				entries[#entries + 1] = e
				e.tp = task.spawn(function()
					local r = table.pack(inst:GetPropertyChangedSignal("Parent"):Wait())
					e.rp = "n" .. r.n .. "@" .. string.format("%.1f", os.clock())
					e.pAt = d(inst.Parent)
				end)
				e.td = task.spawn(function()
					local r = table.pack(inst.Destroying:Wait())
					e.rd = "n" .. r.n
				end)
				e.tn = task.spawn(function()
					local r = table.pack(inst:GetPropertyChangedSignal("Name"):Wait())
					e.rn = "n" .. r.n
				end)
			end
		end
	end)
	emit(string.format("Q0 watched=%d of %d ok=%s %s", #entries, #workspace:GetDescendants(), tostring(okc), okc and "" or clean(ec)))
	local t0 = os.clock()
	local removedRoots = 0
	while os.clock() - t0 < 45 do
		task.wait(0.5)
		removedRoots = 0
		for _, e in entries do
			if e.rp and e.inst.Parent == nil then
				removedRoots += 1
			end
		end
		if removedRoots >= 25 then
			break
		end
	end
	frames(3)
	-- classify
	local roots, descs = {}, {}
	for _, e in entries do
		local gone = not e.inst:IsDescendantOf(game)
		if gone then
			if e.inst.Parent == nil then
				roots[#roots + 1] = e
			else
				descs[#descs + 1] = e
			end
		end
	end
	local function tally(list)
		local t = { pS = 0, pD = 0, dS = 0, dD = 0, nS = 0, nD = 0, locked = 0, free = 0, other = 0 }
		for _, e in list do
			local sp = coroutine.status(e.tp)
			local sd = coroutine.status(e.td)
			local sn = coroutine.status(e.tn)
			t[sp == "dead" and "pD" or "pS"] += 1
			t[sd == "dead" and "dD" or "dS"] += 1
			t[sn == "dead" and "nD" or "nS"] += 1
		end
		return t
	end
	local tr, td = tally(roots), tally(descs)
	local function fmtT(t)
		return string.format("parentSig dead=%d susp=%d | destroying dead=%d susp=%d | nameSig dead=%d susp=%d", t.pD, t.pS, t.dD, t.dS, t.nD, t.nS)
	end
	-- lock state of removed roots, then a local Name change on removed instances: does the Name waiter resume?
	local locks = {}
	for i, e in roots do
		if i > 40 then
			break
		end
		local st = lockState(e.inst)
		locks[st] = (locks[st] or 0) + 1
	end
	local lk = {}
	for k, v in locks do
		lk[#lk + 1] = k .. "=" .. v
	end
	local renamed = {}
	local function rename(list, n, tag)
		local c = 0
		for _, e in list do
			if c >= n then
				break
			end
			if coroutine.status(e.tn) ~= "dead" then
				c += 1
				pcall(function()
					e.inst.Name = e.inst.Name .. "_dw"
				end)
				renamed[#renamed + 1] = { e, tag }
			end
		end
	end
	rename(roots, 15, "root")
	rename(descs, 15, "desc")
	frames(3)
	local rr = { root = { 0, 0 }, desc = { 0, 0 } }
	for _, x in renamed do
		local e, tag = x[1], x[2]
		if coroutine.status(e.tn) == "dead" then
			rr[tag][1] += 1
		else
			rr[tag][2] += 1
		end
	end
	local samples = {}
	for i, e in roots do
		if i > 12 then
			break
		end
		samples[#samples + 1] = e.cls .. "[p=" .. tostring(e.rp) .. ",d=" .. tostring(e.rd) .. ",n=" .. tostring(e.rn) .. "]"
	end
	local dsamples = {}
	for i, e in descs do
		if i > 12 then
			break
		end
		dsamples[#dsamples + 1] = e.cls .. "[p=" .. tostring(e.rp) .. ",d=" .. tostring(e.rd) .. ",n=" .. tostring(e.rn) .. ",parent=" .. d(e.inst.Parent) .. "]"
	end
	emit(string.format("Q1 removedRoots=%d removedDescendants=%d secs=%.0f", #roots, #descs, os.clock() - t0))
	emit("Q2 roots: " .. fmtT(tr) .. " | lock " .. table.concat(lk, ","))
	emit("Q3 descendants: " .. fmtT(td))
	emit(string.format("Q4 local rename after removal -> name waiter resumed: roots %d/%d, descendants %d/%d",
		rr.root[1], rr.root[1] + rr.root[2], rr.desc[1], rr.desc[1] + rr.desc[2]))
	emit("Q5 root samples " .. table.concat(samples, " "))
	emit("Q6 desc samples " .. table.concat(dsamples, " "))
end
emit("DONE")
