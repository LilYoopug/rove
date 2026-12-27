-- dwn: (dw O22-O24, REPL) + (dwf WaitForChild, getconnections). dw: what Destroy (and Debris, ClearAllChildren, a character respawn) does to threads waiting on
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
local NAME = "dwn.txt"
local SECTIONS = { cases = true, gc = false, repl = true, char = false, wfc = true, conns = true }
local ONLY = { ["F01.waitForChildAcrossDestroy"] = true, ["F02.waitForChildAfterDestroy"] = true, ["F03.waitForChildUnparented"] = true, ["O22.waitDuringDestroy"] = true, ["O23.humanoidHealthSignals"] = true, ["O24.debris0VsDefer"] = true }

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
	if ONLY and not ONLY[name] then
		return
	end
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

if SECTIONS.cases then
	-- O: the destroyed instance's own signals, its descendants', its parent's.
	case("O01.destroy", {
		setup = function()
			return tree()
		end,
		wait = treeWait,
		act = function(x)
			x.X:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	case("O02.destroyLoops", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters(treeLoops(x), x.S, 6)
		end,
		act = function(x)
			x.X:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	case("O03.unparentThenDestroy", {
		setup = function()
			return tree()
		end,
		wait = treeWait,
		act = function(x)
			x.X.Parent = nil
		end,
		act2 = function(x)
			x.X:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	case("O04.unparentThenDestroyLoops", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters(treeLoops(x), x.S, 6)
		end,
		act = function(x)
			x.X.Parent = nil
		end,
		act2 = function(x)
			x.X:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	case("O05.destroyUnderOrphan", {
		setup = function()
			return tree(false)
		end,
		wait = function(x)
			waiters(treeLoops(x), x.S, 6)
		end,
		act = function(x)
			x.X:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	case("O06.destroyLoneFolder", {
		setup = function()
			local F = lab(Instance.new("Folder"), "F")
			return {
				F = F,
				S = function()
					return d(F.Parent)
				end,
			}
		end,
		wait = function(x)
			waiters({ { "fDe", x.F, "Destroying" }, { "fCh", x.F, "Changed" }, { "fPa", x.F, "P:Parent" },
				{ "fAC", x.F, "AncestryChanged" }, { "fNm", x.F, "P:Name" } }, x.S)
		end,
		act = function(x)
			x.F:Destroy()
		end,
	})
	-- Waiting, changing and firing after the Destroy.
	case("O07.afterDestroy", {
		setup = function()
			return tree()
		end,
		act = function(x)
			x.X:Destroy()
		end,
		act2 = function(x)
			local X, B = x.X, x.B
			waiters({ { "aCh", X, "Changed" }, { "aNm", X, "P:Name" }, { "aDe", X, "Destroying" }, { "aAC", X, "AncestryChanged" },
				{ "aCA", X, "ChildAdded" }, { "aAt", X, "AttributeChanged" }, { "aBE", B, "Event" }, { "aCN", x.C, "P:Name" },
				{ "aCC", x.C, "Changed" } }, x.S)
			ev("!nm")
			X.Name = "Y"
			ev("!at")
			X:SetAttribute("a", 5)
			ev("!fi")
			B:Fire(9)
			ev("!cn")
			x.C.Name = "C2"
			ev("!pa")
			local n = lab(Instance.new("Folder"), "N")
			local okp, e = pcall(function()
				n.Parent = X
			end)
			ev("par=" .. tostring(okp) .. (okp and "" or (":" .. clean(e))))
			ev("!d2")
			X:Destroy()
			ev("!lk")
			local okl, e2 = pcall(function()
				X.Parent = x.K
			end)
			ev("lock=" .. tostring(okl) .. (okl and "" or (":" .. clean(e2))))
		end,
		final = function(x)
			return x.X.Name .. "/" .. tostring(x.X:GetAttribute("a")) .. "/" .. #x.X:GetChildren() .. "/" .. d(x.X.Parent) .. "/" .. x.C.Name
		end,
	})
	-- Events queued in the same resumption as the Destroy (Deferred places hold them).
	case("O08.fireThenDestroy", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters({ { "bEv", x.B, "Event" }, { "xNm", x.X, "P:Name" }, { "xCh", x.X, "Changed" }, { "xAt", x.X, "AttributeChanged" },
				{ "cNm", x.C, "P:Name" }, { "xDe", x.X, "Destroying" }, { "kCA", x.K, "ChildAdded" }, { "xAC", x.X, "AncestryChanged" } }, x.S)
			-- a handler-like thread: resumes on B's event, then sits in task.wait while X is destroyed
			local gen = CASE
			local th = task.spawn(function()
				local r = table.pack(x.B.Event:Wait())
				ev("h1" .. dargs(r) .. safe(x.S), gen)
				task.wait(0.05)
				ev("h2" .. safe(x.S), gen)
				local r2 = table.pack(x.B.Event:Wait())
				ev("h3" .. dargs(r2), gen)
			end)
			TH[#TH + 1] = { "hT", th }
		end,
		act = function(x)
			x.B:Fire(1)
			x.X.Name = "Z"
			x.C.Name = "C3"
			x.X:SetAttribute("a", 2)
			local n = lab(Instance.new("Folder"), "N")
			n.Parent = x.K
			x.X:Destroy()
		end,
		frames = 8,
	})
	case("O09.destroyThenFire", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters({ { "bEv", x.B, "Event" }, { "xNm", x.X, "P:Name" } }, x.S)
		end,
		act = function(x)
			x.X:Destroy()
			x.B:Fire(2)
			x.X.Name = "W"
		end,
	})
	-- ClearAllChildren: every child destroyed, the container kept.
	case("O10.clearAllChildren", {
		setup = function()
			local K = lab(Instance.new("Folder"), "K")
			K.Name = "DwK" .. CASE
			local X1 = lab(Instance.new("Folder"), "X1")
			X1.Name = "X1"
			local Y1 = lab(Instance.new("Folder"), "Y1")
			Y1.Name = "Y1"
			Y1.Parent = X1
			local X2 = lab(Instance.new("Part"), "X2")
			X2.Name = "X2"
			X2.Anchored = true
			X2.CanCollide = false
			local B2 = lab(Instance.new("BindableEvent"), "B2")
			B2.Name = "B2"
			X1.Parent = K
			X2.Parent = K
			B2.Parent = K
			K.Parent = RS
			local x = { K = K, X1 = X1, Y1 = Y1, X2 = X2, B2 = B2 }
			x.S = function()
				return d(X1.Parent) .. "/" .. d(Y1.Parent) .. "/" .. d(X2.Parent) .. "/" .. d(B2.Parent) .. "/" .. #K:GetChildren()
			end
			x.cleanup = function()
				K:Destroy()
			end
			return x
		end,
		wait = function(x)
			waiters({ { "KCR", x.K, "ChildRemoved" }, { "KDR", x.K, "DescendantRemoving" }, { "KCA", x.K, "ChildAdded" } }, x.S, 6)
			waiters({ { "kCh", x.K, "Changed" }, { "1De", x.X1, "Destroying" }, { "1AC", x.X1, "AncestryChanged" },
				{ "1Ch", x.X1, "Changed" }, { "1Nm", x.X1, "P:Name" }, { "yDe", x.Y1, "Destroying" },
				{ "yAC", x.Y1, "AncestryChanged" }, { "yCA", x.Y1, "ChildAdded" }, { "2To", x.X2, "Touched" },
				{ "2De", x.X2, "Destroying" }, { "bEv", x.B2, "Event" }, { "bDe", x.B2, "Destroying" } }, x.S)
		end,
		act = function(x)
			x.K:ClearAllChildren()
		end,
		act2 = function(x)
			local n = lab(Instance.new("Folder"), "N")
			n.Parent = x.K
			local okl, e = pcall(function()
				x.X1.Parent = x.K
			end)
			ev("lock=" .. tostring(okl) .. (okl and "" or (":" .. clean(e))))
		end,
		final = function(x)
			return x.S()
		end,
	})
	-- Debris.
	local T0 = 0
	local function debrisCase(name, delay, nframes)
		case(name, {
			setup = function()
				return tree()
			end,
			wait = function(x)
				local S = function()
					return x.S() .. "/" .. string.format("%.2f", os.clock() - T0)
				end
				waiters({ { "xDe", x.X, "Destroying" }, { "xCh", x.X, "Changed" }, { "xNm", x.X, "P:Name" },
					{ "xAC", x.X, "AncestryChanged" }, { "cAC", x.C, "AncestryChanged" }, { "bEv", x.B, "Event" },
					{ "kCR", x.K, "ChildRemoved" } }, S)
			end,
			act = function(x)
				T0 = os.clock()
				Debris:AddItem(x.X, delay)
			end,
			frames = nframes,
			final = function(x)
				return x.S()
			end,
		})
	end
	debrisCase("O11.debris0.1", 0.1, 24)
	debrisCase("O12.debris0", 0, 10)
	-- An ancestor destroyed: class events of descendants.
	case("O13.ancestorClassEvents", {
		setup = function()
			local K = lab(Instance.new("Folder"), "K")
			K.Name = "DwK" .. CASE
			local A = lab(Instance.new("Folder"), "A")
			A.Name = "A"
			local M = lab(Instance.new("Model"), "M")
			M.Name = "M"
			local P = lab(Instance.new("Part"), "P")
			P.Name = "P"
			P.Anchored = true
			P.CanCollide = false
			local H = lab(Instance.new("Humanoid"), "H")
			local E = lab(Instance.new("BindableEvent"), "E")
			local RE = lab(Instance.new("RemoteEvent"), "RE")
			local URE = lab(Instance.new("UnreliableRemoteEvent"), "URE")
			local CD = lab(Instance.new("ClickDetector"), "CD")
			local PP = lab(Instance.new("ProximityPrompt"), "PP")
			E.Parent = P
			RE.Parent = P
			URE.Parent = P
			CD.Parent = P
			PP.Parent = P
			P.Parent = M
			H.Parent = M
			M.Parent = A
			A.Parent = K
			K.Parent = RS
			local x = { K = K, A = A, M = M, P = P, H = H, E = E, RE = RE, URE = URE, CD = CD, PP = PP }
			x.S = function()
				return d(A.Parent) .. "/" .. d(M.Parent) .. "/" .. d(P.Parent) .. "/" .. d(E.Parent)
			end
			x.cleanup = function()
				K:Destroy()
			end
			return x
		end,
		wait = function(x)
			waiters({ { "eEv", x.E, "Event" }, { "rOC", x.RE, "OnClientEvent" }, { "uOC", x.URE, "OnClientEvent" },
				{ "cMC", x.CD, "MouseClick" }, { "cHo", x.CD, "MouseHoverEnter" }, { "pTr", x.PP, "Triggered" },
				{ "pSh", x.PP, "PromptShown" }, { "pTo", x.P, "Touched" }, { "hDi", x.H, "Died" }, { "hHC", x.H, "HealthChanged" },
				{ "hSC", x.H, "StateChanged" }, { "hRu", x.H, "Running" }, { "eDe", x.E, "Destroying" },
				{ "eAC", x.E, "AncestryChanged" }, { "rAC", x.RE, "AncestryChanged" }, { "rDe", x.RE, "Destroying" },
				{ "mAC", x.M, "AncestryChanged" }, { "mDe", x.M, "Destroying" }, { "hDe", x.H, "Destroying" },
				{ "aDe", x.A, "Destroying" }, { "aCh", x.A, "Changed" } }, x.S)
		end,
		act = function(x)
			x.A:Destroy()
		end,
		final = function(x)
			return x.S()
		end,
	})
	-- A Humanoid model in the Workspace (far away, anchored).
	local function humModel()
		local M = lab(Instance.new("Model"), "M")
		M.Name = "DwHum" .. CASE
		local H = lab(Instance.new("Humanoid"), "H")
		local head = lab(Instance.new("Part"), "Hd")
		head.Name = "Head"
		head.Size = Vector3.new(2, 1, 1)
		local root = lab(Instance.new("Part"), "Rt")
		root.Name = "HumanoidRootPart"
		root.Size = Vector3.new(2, 2, 1)
		for _, p in { head, root } do
			p.Anchored = true
			p.CanCollide = false
			p.CanTouch = false
			p.CanQuery = false
		end
		root.CFrame = CFrame.new(3000, 4000 + CASE * 20, 3000)
		head.CFrame = root.CFrame * CFrame.new(0, 1.5, 0)
		head.Parent = M
		root.Parent = M
		H.Parent = M
		M.PrimaryPart = root
		M.Parent = workspace
		local x = { M = M, H = H, head = head, root = root }
		x.S = function()
			return d(M.Parent) .. "/" .. d(H.Parent) .. "/" .. string.format("%g", H.Health)
		end
		x.cleanup = function()
			M:Destroy()
		end
		return x
	end
	local function humWaiters(x)
		waiters({ { "hDi", x.H, "Died" }, { "hHC", x.H, "HealthChanged" }, { "hSC", x.H, "StateChanged" },
			{ "hCh", x.H, "Changed" }, { "hDe", x.H, "Destroying" }, { "hAC", x.H, "AncestryChanged" },
			{ "mAC", x.M, "AncestryChanged" }, { "mDe", x.M, "Destroying" }, { "hNm", x.H, "P:Name" },
			{ "rTo", x.root, "Touched" } }, x.S)
	end
	case("O14.humanoidModelDestroyed", {
		setup = humModel,
		wait = humWaiters,
		act = function(x)
			x.M:Destroy()
		end,
	})
	case("O15.humanoidKilledThenDestroyed", {
		setup = humModel,
		wait = humWaiters,
		act = function(x)
			x.H.Health = 0
		end,
		frames = 20,
		act2 = function(x)
			x.M:Destroy()
		end,
	})
	case("O16.humanoidKilledAndDestroyed", {
		setup = humModel,
		wait = humWaiters,
		act = function(x)
			x.H.Health = 0
			x.M:Destroy()
		end,
		frames = 20,
	})
	-- Tweens.
	local function tweenTree()
		local x = tree()
		x.tw = lab(TweenService:Create(x.X, TweenInfo.new(0.3, Enum.EasingStyle.Linear), { Transparency = 1 }), "TW")
		return x
	end
	local function tweenWait(x)
		x.tw:Play()
		waiters({ { "tC", x.tw, "Completed" }, { "tDe", x.tw, "Destroying" }, { "xDe", x.X, "Destroying" } }, function()
			return d(x.tw.PlaybackState) .. "/" .. string.format("%.2f", x.X.Transparency)
		end)
	end
	local function tweenFinal(x)
		return d(x.tw.PlaybackState) .. "/" .. string.format("%.3f", x.X.Transparency) .. "/" .. d(x.tw.Parent)
	end
	case("O17.tweenTargetDestroyed", {
		setup = tweenTree,
		wait = tweenWait,
		act = function(x)
			x.X:Destroy()
		end,
		frames = 40,
		final = tweenFinal,
	})
	case("O18.tweenDestroyed", {
		setup = tweenTree,
		wait = tweenWait,
		act = function(x)
			x.tw:Destroy()
		end,
		frames = 40,
		final = tweenFinal,
	})
	case("O19.tweenCompletes", {
		setup = tweenTree,
		wait = tweenWait,
		act = function() end,
		frames = 40,
		final = tweenFinal,
	})
	-- A script resuming or cancelling a thread left waiting by a Destroy.
	case("O20.manualResume", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters({ { "m1", x.X, "P:Name" }, { "m2", x.X, "ChildAdded" }, { "m3", x.B, "Event" }, { "m4", x.C, "Changed" } }, x.S)
		end,
		act = function(x)
			x.X:Destroy()
		end,
		act2 = function()
			local function st(i)
				return string.sub(coroutine.status(TH[i][2]), 1, 1)
			end
			local ok, e = coroutine.resume(TH[1][2], "r1", 2)
			ev("cr=" .. tostring(ok) .. ":" .. clean(e) .. ":" .. st(1))
			local ok2, e2 = pcall(task.spawn, TH[2][2], "r2")
			ev("ts=" .. tostring(ok2) .. ":" .. (ok2 and "" or clean(e2)) .. ":" .. st(2))
			local ok3, e3 = pcall(task.cancel, TH[3][2])
			ev("tc=" .. tostring(ok3) .. ":" .. (ok3 and "" or clean(e3)) .. ":" .. st(3))
			local ok4, e4 = coroutine.resume(TH[4][2], "r4")
			ev("cr4=" .. tostring(ok4) .. ":" .. clean(e4) .. ":" .. st(4))
		end,
	})
	-- The abs5 finding: a GUI's layout property signals.
	case("O21.guiFrameDestroyed", {
		setup = function()
			local pg = lp:FindFirstChildOfClass("PlayerGui")
			local sg = lab(Instance.new("ScreenGui"), "SG")
			sg.Name = "DwGui" .. CASE
			sg.ResetOnSpawn = false
			local f = lab(Instance.new("Frame"), "FR")
			f.Size = UDim2.fromOffset(100, 50)
			f.Position = UDim2.fromOffset(10, 20)
			local c = lab(Instance.new("Frame"), "FC")
			c.Size = UDim2.fromScale(0.5, 0.5)
			c.Parent = f
			f.Parent = sg
			sg.Parent = pg
			local x = { sg = sg, f = f, c = c }
			x.S = function()
				return d(f.Parent) .. "/" .. d(c.Parent)
			end
			x.cleanup = function()
				sg:Destroy()
			end
			return x
		end,
		wait = function(x)
			waiters({ { "fAS", x.f, "P:AbsoluteSize" }, { "fAP", x.f, "P:AbsolutePosition" }, { "fCh", x.f, "Changed" },
				{ "fAC", x.f, "AncestryChanged" }, { "fDe", x.f, "Destroying" }, { "cAS", x.c, "P:AbsoluteSize" },
				{ "cCh", x.c, "Changed" }, { "cAC", x.c, "AncestryChanged" }, { "gCR", x.sg, "ChildRemoved" } }, x.S)
		end,
		act = function(x)
			x.f:Destroy()
		end,
		frames = 8,
	})
	-- Waits started while the Destroy is still running (inside handlers it resumed).
	case("O22.waitDuringDestroy", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			local gen = CASE
			local function inner(tag, sig, snap)
				local th = task.spawn(function()
					local r = table.pack(sig:Wait())
					ev(tag .. dargs(r) .. safe(snap), gen)
				end)
				TH[#TH + 1] = { tag, th }
			end
			-- in X.Destroying (X still in K, nothing unparented yet)
			TH[#TH + 1] = { "de", task.spawn(function()
				x.X.Destroying:Wait()
				ev("de", gen)
				inner("dNm", x.X:GetPropertyChangedSignal("Name"))
				inner("dCh", x.X.Changed, x.S)
				inner("dAC", x.X.AncestryChanged, x.S)
				inner("dBE", x.B.Event)
				inner("dCN", x.C:GetPropertyChangedSignal("Name"))
				inner("dDe", x.X.Destroying)
			end) }
			-- in K.ChildRemoved (X unparented, its children not destroyed yet)
			TH[#TH + 1] = { "kcr", task.spawn(function()
				x.K.ChildRemoved:Wait()
				ev("kcr", gen)
				inner("rNm", x.X:GetPropertyChangedSignal("Name"))
				inner("rBE", x.B.Event)
				inner("rCR", x.X.ChildRemoved, x.S)
				inner("rCN", x.C:GetPropertyChangedSignal("Name"))
			end) }
			-- in B.Destroying (the last child of X being destroyed)
			TH[#TH + 1] = { "bde", task.spawn(function()
				x.B.Destroying:Wait()
				ev("bde", gen)
				inner("bNm", x.X:GetPropertyChangedSignal("Name"))
				inner("bBE", x.B.Event)
				inner("bCR", x.X.ChildRemoved, x.S)
			end) }
		end,
		act = function(x)
			x.X:Destroy()
		end,
		act2 = function(x)
			ev("!nm")
			x.X.Name = "Q"
			ev("!fi")
			x.B:Fire(5)
			ev("!cn")
			x.C.Name = "C9"
			ev("!ad")
			local n = lab(Instance.new("Folder"), "N")
			n.Parent = x.X
			ev("!rm")
			n.Parent = nil
		end,
	})
	-- Side check: a local Humanoid's Health signals.
	case("O23.humanoidHealthSignals", {
		setup = humModel,
		wait = function(x)
			waiters({ { "hCh", x.H, "Changed" }, { "hPH", x.H, "P:Health" }, { "hHC", x.H, "HealthChanged" },
				{ "hSC", x.H, "StateChanged" }, { "hDi", x.H, "Died" } }, x.S)
		end,
		act = function(x)
			x.H.Health = 50
		end,
		frames = 10,
		act2 = function(x)
			x.H.Health = 0
		end,
		frames2 = 30,
	})
	-- Debris:AddItem(x, 0) against task.defer calls around it.
	case("O24.debris0VsDefer", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			waiters({ { "xDe", x.X, "Destroying" } }, x.S)
		end,
		act = function(x)
			task.defer(function()
				ev("!dB")
			end)
			Debris:AddItem(x.X, 0)
			task.defer(function()
				ev("!dA")
			end)
		end,
	})
end

-- Replicated removals: what the server removes, seen on this client (destroyed = Parent locked).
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
if SECTIONS.repl then
	CASE += 1
	LOG, NLOG, TH = {}, 0, {}
	local seen = {}
	local nrem = 0
	local alive = true
	local gen = CASE
	local t0 = os.clock()
	task.spawn(function()
		while alive and nrem < 400 do
			local inst = workspace.DescendantRemoving:Wait()
			nrem += 1
			if alive and LBL[inst] == nil and #seen < 60 then
				seen[#seen + 1] = { inst, string.format("%.1f", os.clock() - t0) }
			end
		end
	end)
	while os.clock() - t0 < 20 and #seen < 60 do
		task.wait(0.25)
	end
	alive = false
	frames(3)
	local stats = {}
	local samples = {}
	for _, e in seen do
		local inst = e[1]
		local okc, cls = pcall(function()
			return inst.ClassName
		end)
		local st = lockState(inst)
		local key = st
		stats[key] = (stats[key] or 0) + 1
		if #samples < 25 then
			samples[#samples + 1] = (okc and cls or "?") .. ":" .. st .. "@" .. e[2]
		end
	end
	local o = {}
	for k, v in stats do
		o[#o + 1] = k .. "=" .. v
	end
	table.sort(o)
	emit("REPL removals=" .. nrem .. " sampled=" .. #seen .. " " .. table.concat(o, " ") .. " | " .. table.concat(samples, " "))
	LOG = nil
end

-- GC: which of these become garbage once nothing references them (weak-valued table, then full
-- GC cycles). A tag shows + if its object is still alive, - if it was collected.
if SECTIONS.gc then
	local weak = setmetatable({}, { __mode = "v" })
	local order = {}
	local HOLD = {}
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
	mk("G01", function()
		local th = coroutine.create(function()
			coroutine.yield()
		end)
		coroutine.resume(th)
		reg("G01.yieldedThread", th)
	end)
	mk("G02", function()
		reg("G02.taskWait1000Thread", task.spawn(function()
			task.wait(1000)
		end))
	end)
	mk("G03", function()
		local f = Instance.new("Folder")
		local th = task.spawn(function()
			local keep = f
			f.Changed:Wait()
			keep.Name = "x"
		end)
		reg("G03.liveOrphan.waiter", th)
		reg("G03.liveOrphan.folder", f)
	end)
	mk("G04", function()
		local f = Instance.new("Folder")
		local c = Instance.new("Folder")
		c.Parent = f
		f.Parent = RS
		local th = task.spawn(function()
			local keep = f
			f:GetPropertyChangedSignal("Name"):Wait()
			keep.Name = "x"
		end)
		f:Destroy()
		reg("G04.destroyed.waiter", th)
		reg("G04.destroyed.folder", f)
		reg("G04.destroyed.child", c)
	end)
	mk("G05", function()
		local f = Instance.new("Folder")
		f.Parent = RS
		local sig = f:GetPropertyChangedSignal("Name")
		local th = task.spawn(function()
			sig:Wait()
		end)
		f:Destroy()
		reg("G05.sigOnly.waiter", th)
		reg("G05.sigOnly.folder", f)
		reg("G05.sigOnly.signal", sig)
	end)
	mk("G06", function()
		local f = Instance.new("Folder")
		f.Parent = RS
		f:Destroy()
		reg("G06.destroyedNoWaiter.folder", f)
	end)
	mk("G07", function()
		local f = Instance.new("Folder")
		f.Name = "DwG07"
		f.Parent = RS
		reg("G07.liveInDataModel.folder", f)
	end)
	mk("G08", function()
		reg("G08.orphanNoWaiter.folder", Instance.new("Folder"))
	end)
	mk("G09", function()
		local b = Instance.new("BindableEvent")
		b.Parent = RS
		local th = task.spawn(function()
			local keep = b
			b.Event:Wait()
			keep.Name = "x"
		end)
		b:Destroy()
		reg("G09.bindable.waiter", th)
		reg("G09.bindable.event", b)
	end)
	mk("G10", function()
		local p = Instance.new("Part")
		p.Parent = RS
		p:Destroy()
		local th = task.spawn(function()
			local keep = p
			p.Destroying:Wait()
			keep.Name = "x"
		end)
		reg("G10.destroyingAfter.waiter", th)
		reg("G10.destroyingAfter.part", p)
	end)
	mk("G11", function()
		local a = Instance.new("Folder")
		local m = Instance.new("Folder")
		local leaf = Instance.new("Folder")
		leaf.Parent = m
		m.Parent = a
		a.Parent = RS
		local th = task.spawn(function()
			local keep = leaf
			leaf.ChildAdded:Wait()
			keep.Name = "x"
		end)
		a:Destroy()
		reg("G11.descendant.waiter", th)
		reg("G11.descendant.leaf", leaf)
		reg("G11.descendant.mid", m)
		reg("G11.descendant.root", a)
	end)
	mk("G12", function()
		local f = Instance.new("Folder")
		f.Name = "DwG12"
		f.Parent = RS
		local th = task.spawn(function()
			local keep = f
			f.ChildAdded:Wait()
			keep.Name = "x"
		end)
		reg("G12.liveInDataModel.waiter", th)
		reg("G12.liveInDataModel.folder", f)
	end)
	mk("G13", function()
		local p = Instance.new("Part")
		p.Parent = RS
		local th = task.spawn(function()
			local keep = p
			p.AttributeChanged:Wait()
			keep.Name = "x"
		end)
		p:Destroy()
		reg("G13.attr.waiter", th)
		reg("G13.attr.part", p)
	end)
	mk("G14", function()
		local f = Instance.new("Folder")
		f.Parent = RS
		local th = task.spawn(function()
			f:GetPropertyChangedSignal("Name"):Wait()
		end)
		f:Destroy()
		HOLD[1] = th
		reg("G14.heldByScript.waiter", th)
		reg("G14.heldByScript.folder", f)
	end)
	mk("G15", function()
		local f = Instance.new("Folder")
		f.Parent = RS
		f.Parent = nil
		local th = task.spawn(function()
			local keep = f
			f:GetPropertyChangedSignal("Name"):Wait()
			keep.Name = "x"
		end)
		reg("G15.unparented.waiter", th)
		reg("G15.unparented.folder", f)
	end)
	mk("G16", function()
		local p = Instance.new("Part")
		p.Anchored = true
		p.CanCollide = false
		p.CFrame = CFrame.new(3000, 3000, 3000)
		p.Parent = workspace
		local th = task.spawn(function()
			local keep = p
			p.Touched:Wait()
			keep.Name = "x"
		end)
		Debris:AddItem(p, 0)
		reg("G16.debrisTouched.waiter", th)
		reg("G16.debrisTouched.part", p)
	end)
	mk("G17", function()
		local k = Instance.new("Folder")
		local c = Instance.new("Folder")
		c.Parent = k
		k.Parent = RS
		local th = task.spawn(function()
			local keep = c
			c:GetPropertyChangedSignal("Name"):Wait()
			keep.Name = "x"
		end)
		k:ClearAllChildren()
		reg("G17.clearAllChildren.waiter", th)
		reg("G17.clearAllChildren.child", c)
		reg("G17.clearAllChildren.container", k)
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
	emit("GC0 before " .. report())
	local cyc, secs = fullGC(40)
	emit(string.format("GC1 cycles=%d secs=%.1f ", cyc, secs) .. report())
	local cyc2, secs2 = fullGC(40)
	emit(string.format("GC2 cycles=%d secs=%.1f ", cyc2, secs2) .. report())
	-- Bulk: 2000 folders (4 children each) with a thread waiting forever on each, destroyed or only
	-- unparented; how many threads and folders survive full GC cycles.
	local function bulk(kind, n)
		local w = setmetatable({}, { __mode = "v" })
		local list = {}
		for i = 1, n do
			local f = Instance.new("Folder")
			for _ = 1, 4 do
				Instance.new("Folder").Parent = f
			end
			f.Parent = RS
			w[i] = task.spawn(function()
				local keep = f
				f:GetPropertyChangedSignal("Name"):Wait()
				keep.Name = "x"
			end)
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
	local function count(w, a, b)
		local c = 0
		for i = a, b do
			if w[i] ~= nil then
				c += 1
			end
		end
		return c
	end
	local okb, eb = pcall(function()
		fullGC(30)
		local c0 = collectgarbage("count")
		local wd = bulk("destroy", 2000)
		local wu = bulk("unparent", 2000)
		local c1 = collectgarbage("count")
		local cyc3, secs3 = fullGC(40)
		local c2 = collectgarbage("count")
		emit(string.format("GCBULK cycles=%d secs=%.1f destroyed: threads %d/2000 folders %d/2000 | unparented: threads %d/2000 folders %d/2000 | KB base=%.0f made=%+.0f afterGC=%+.0f",
			cyc3, secs3, count(wd, 1, 2000), count(wd, 2001, 4000), count(wu, 1, 2000), count(wu, 2001, 4000), c0, c1 - c0, c2 - c0))
	end)
	if not okb then
		emit("GCBULK ERR " .. clean(eb))
	end
end

-- The local character killed once: waiters on the old character's signals across the respawn.
if SECTIONS.char then
	local cweak = setmetatable({}, { __mode = "v" })
	local corder = {}
	local function creg(tag, obj)
		cweak[tag] = obj
		corder[#corder + 1] = tag
	end
	local function charSection()
		local char = lp.Character
		local t0 = os.clock()
		while (not char or not char.Parent or not char:FindFirstChildOfClass("Humanoid") or not char:FindFirstChild("HumanoidRootPart"))
			and os.clock() - t0 < 25 do
			task.wait(0.2)
			char = lp.Character
		end
		local hum = char and char:FindFirstChildOfClass("Humanoid")
		local hrp = char and char:FindFirstChild("HumanoidRootPart")
		if not (char and hum and hrp) then
			emit("CHAR=nochar")
			return
		end
		CASE += 1
		LOG, NLOG, TH = {}, 0, {}
		lab(char, "CHR")
		lab(hum, "HUM")
		lab(hrp, "HRP")
		local kid = lab(Instance.new("Folder"), "KID")
		kid.Name = "DwKid"
		local kb = lab(Instance.new("BindableEvent"), "KB")
		kb.Parent = kid
		kid.Parent = char
		local T = os.clock()
		local S = function()
			return string.format("%.2f", os.clock() - T) .. "/" .. d(char.Parent) .. "/" .. #char:GetChildren() .. "/"
				.. string.format("%g", hum.Health) .. "/" .. d(kid.Parent) .. "/" .. d(lp.Character)
		end
		frames(3)
		waiters({ { "cAC", char, "AncestryChanged" }, { "cDe", char, "Destroying" }, { "cPa", char, "P:Parent" },
			{ "cNm", char, "P:Name" }, { "hDi", hum, "Died" }, { "hHC", hum, "HealthChanged" }, { "hAC", hum, "AncestryChanged" },
			{ "hDe", hum, "Destroying" }, { "hNm", hum, "P:Name" }, { "hAt", hum, "A:dwzz" }, { "rDe", hrp, "Destroying" },
			{ "rAC", hrp, "AncestryChanged" }, { "rNm", hrp, "P:Name" }, { "kDe", kid, "Destroying" },
			{ "kAC", kid, "AncestryChanged" }, { "kCh", kid, "Changed" }, { "kNm", kid, "P:Name" }, { "kbE", kb, "Event" },
			{ "kbD", kb, "Destroying" }, { "pCR", lp, "CharacterRemoving" }, { "pCA", lp, "CharacterAdded" } }, S)
		waiters({ { "CCR", char, "ChildRemoved" }, { "CDR", char, "DescendantRemoving" } }, S, 3)
		frames(3)
		ev("st0[" .. sts() .. "]")
		ev("!KILL")
		T = os.clock()
		hum.Health = 0
		ev("!KILLED")
		local newChar
		local tRemoved, tNew
		local fell = false
		while os.clock() - T < 30 do
			task.wait(0.1)
			if not tRemoved and char.Parent == nil then
				tRemoved = os.clock() - T
				ev("!REMOVED@" .. string.format("%.2f", tRemoved))
			end
			if not tNew and lp.Character ~= nil and lp.Character ~= char then
				tNew = os.clock() - T
				newChar = lp.Character
				ev("!NEW@" .. string.format("%.2f", tNew))
			end
			if tRemoved and tNew and os.clock() - T > math.max(tRemoved, tNew) + 2 then
				break
			end
			if not fell and not tRemoved and not tNew and os.clock() - T > 12 then
				-- no respawn: drop what is left of the character below FallenPartsDestroyHeight
				fell = true
				local okf, ef = pcall(function()
					local part = char:FindFirstChild("HumanoidRootPart") or char:FindFirstChildWhichIsA("BasePart")
					part.CFrame = CFrame.new(part.Position.X, workspace.FallenPartsDestroyHeight - 200, part.Position.Z)
				end)
				ev("!FALL=" .. tostring(okf) .. (okf and "" or (":" .. clean(ef))))
			end
		end
		frames(5, true)
		local stEnd = sts()
		ev("lock:char=" .. lockState(char) .. ",hum=" .. lockState(hum) .. ",hrp=" .. lockState(hrp) .. ",kid=" .. lockState(kid))
		local okk, ek = pcall(function()
			kid.Parent = RS
		end)
		local fin = "old.Parent=" .. d(char.Parent) .. " #old=" .. #char:GetChildren() .. " hum.Parent=" .. d(hum.Parent)
			.. " hrp.Parent=" .. d(hrp.Parent) .. " kidParentBefore=" .. d(okk and char or kid.Parent) .. " kidReparent="
			.. tostring(okk) .. (okk and "" or (":" .. clean(ek))) .. " new=" .. d(newChar)
		if okk then
			kid:Destroy()
		end
		local log = table.concat(LOG, " ")
		LOG = nil
		emit("CHAR=ok " .. fin .. " | " .. log .. " || st[" .. stEnd .. "]")
		creg("old.character", char)
		creg("old.humanoid", hum)
		creg("old.rootpart", hrp)
		creg("old.kid", kid)
		for _, e in TH do
			creg("w." .. e[1], e[2])
		end
		TH = {}
	end
	local okc, ec = pcall(charSection)
	if not okc then
		emit("CHAR=ERR " .. clean(ec))
	end
	TH = {}
	local cyc, secs = fullGC(40)
	local o = {}
	for _, tag in corder do
		local v = cweak[tag]
		if v == nil then
			o[#o + 1] = tag .. "=-"
		elseif type(v) == "thread" then
			o[#o + 1] = tag .. "=+" .. string.sub(coroutine.status(v), 1, 1)
		else
			o[#o + 1] = tag .. "=+"
		end
	end
	emit(string.format("CHARGC cycles=%d secs=%.1f ", cyc, secs) .. table.concat(o, " "))
end

-- WaitForChild calls in spawned threads: <tag>(<result>) when the call returned.
local function WFC(tag, inst, name, timeout, snap)
	local gen = CASE
	local t0 = os.clock()
	local th = task.spawn(function()
		local ok, r = pcall(function()
			if timeout then
				return inst:WaitForChild(name, timeout)
			end
			return inst:WaitForChild(name)
		end)
		ev(tag .. (ok and ("(" .. d(r) .. ")") or ("!err:" .. clean(r))) .. string.format("@%.2f", os.clock() - t0) .. safe(snap), gen)
	end)
	TH[#TH + 1] = { tag, th }
end
if SECTIONS.wfc then
	case("F01.waitForChildAcrossDestroy", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			WFC("fZ", x.X, "Z", nil, x.S)
			WFC("fZ1", x.X, "Z", 1, x.S)
			WFC("fC", x.X, "C", nil, x.S)
			WFC("cZ", x.C, "Z", nil, x.S)
			WFC("cZ1", x.C, "Z", 1, x.S)
			WFC("gZ", x.G, "Z", nil, x.S)
			WFC("kZ", x.K, "Z", nil, x.S)
		end,
		act = function(x)
			x.X:Destroy()
		end,
		frames = 90,
		act2 = function(x)
			-- a child named Z parented into the destroyed X and into the destroyed C
			local z = lab(Instance.new("Folder"), "Z")
			z.Name = "Z"
			local okp, e = pcall(function()
				z.Parent = x.X
			end)
			ev("zX=" .. tostring(okp) .. (okp and "" or (":" .. clean(e))))
			local z2 = lab(Instance.new("Folder"), "Z2")
			z2.Name = "Z"
			local okp2, e2 = pcall(function()
				z2.Parent = x.C
			end)
			ev("zC=" .. tostring(okp2) .. (okp2 and "" or (":" .. clean(e2))))
			local z3 = lab(Instance.new("Folder"), "Z3")
			z3.Name = "Z"
			z3.Parent = x.K
		end,
		frames2 = 8,
	})
	case("F02.waitForChildAfterDestroy", {
		setup = function()
			return tree()
		end,
		act = function(x)
			x.X:Destroy()
		end,
		act2 = function(x)
			WFC("aZ", x.X, "Z", nil, x.S)
			WFC("aZ03", x.X, "Z", 0.3, x.S)
			WFC("aC", x.X, "C", nil, x.S)
			WFC("aCZ", x.C, "Z", nil, x.S)
			ev("!w")
			for _ = 1, 40 do
				task.wait()
			end
			ev("!add")
			local z = lab(Instance.new("Folder"), "Z")
			z.Name = "Z"
			local okp, e = pcall(function()
				z.Parent = x.X
			end)
			ev("zX=" .. tostring(okp) .. (okp and "" or (":" .. clean(e))))
			local z2 = lab(Instance.new("Folder"), "Z2")
			z2.Name = "Z"
			pcall(function()
				z2.Parent = x.C
			end)
		end,
		frames2 = 8,
	})
	case("F03.waitForChildUnparented", {
		setup = function()
			return tree()
		end,
		wait = function(x)
			WFC("uZ", x.X, "Z", nil, x.S)
			WFC("uZ1", x.X, "Z", 1, x.S)
		end,
		act = function(x)
			x.X.Parent = nil
		end,
		frames = 70,
		act2 = function(x)
			local z = lab(Instance.new("Folder"), "Z")
			z.Name = "Z"
			z.Parent = x.X
		end,
		frames2 = 8,
	})
end

-- getconnections (Mac executor API) on signals with a :Wait() thread, before and after Destroy.
if SECTIONS.conns then
	local function cinfo(c)
		local parts = {}
		for _, k in { "Connected", "Enabled", "ForeignState", "LuaConnection" } do
			local ok, v = pcall(function()
				return c[k]
			end)
			parts[#parts + 1] = k:sub(1, 2) .. "=" .. (ok and tostring(v) or "E")
		end
		local okf, f = pcall(function()
			return c.Function
		end)
		parts[#parts + 1] = "Fn=" .. (okf and type(f) or "E")
		local okt, t = pcall(function()
			return c.Thread
		end)
		parts[#parts + 1] = "Th=" .. (okt and type(t) or "E")
		return table.concat(parts, ",")
	end
	local function conns(tag, sig)
		local ok, list = pcall(getconnections, sig)
		if not ok then
			return tag .. ":err:" .. clean(list), {}
		end
		local o = {}
		for i, c in list do
			o[#o + 1] = "[" .. cinfo(c) .. "]"
		end
		return tag .. ":n=" .. #list .. table.concat(o, ""), list
	end
	CASE += 1
	LOG, NLOG, TH = {}, 0, {}
	local okc, ec = pcall(function()
		local x = tree()
		emit("K0 " .. (conns("none", x.X:GetPropertyChangedSignal("Name"))))
		W("xNm", x.X:GetPropertyChangedSignal("Name"), x.S)
		W("bEv", x.B.Event, x.S)
		task.wait()
		local s1, l1 = conns("xNm", x.X:GetPropertyChangedSignal("Name"))
		local s2, l2 = conns("bEv", x.B.Event)
		emit("K1 before " .. s1 .. " " .. s2)
		x.X:Destroy()
		task.wait()
		local s3 = conns("xNm", x.X:GetPropertyChangedSignal("Name"))
		local s4 = conns("bEv", x.B.Event)
		local old = {}
		for _, c in l1 do
			old[#old + 1] = "[" .. cinfo(c) .. "]"
		end
		for _, c in l2 do
			old[#old + 1] = "[" .. cinfo(c) .. "]"
		end
		emit("K2 after " .. s3 .. " " .. s4 .. " held:" .. table.concat(old, "") .. " st[" .. sts() .. "]")
		x.K:Destroy()
	end)
	if not okc then
		emit("K ERR " .. clean(ec))
	end
	LOG = nil
end
emit("DONE")
