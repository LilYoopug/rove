-- t5snd: Sound load latency (frames) for Jailbreak Std.Audio asset ids, and what a thread in
-- s.Loaded:Wait() holding the Sound does when the Sound is destroyed / unparented before it loads.
-- Real-oracle rules: no :Connect, only :Wait()/polling, bounded waits, writefile after each case, DONE last.
local NAME = "t5snd.txt"
local out = {}
local function emit(s) out[#out + 1] = s; pcall(writefile, NAME, table.concat(out, "\n")) end
local RS = game:GetService("RunService")
local CP = game:GetService("ContentProvider")
emit("HEADER exec=" .. tostring(identifyexecutor and identifyexecutor() or "?") .. " place=" .. game.PlaceId)
local ids = {"rbxassetid://16652900272", "rbxassetid://4752401149", "rbxassetid://2140554034", "rbxassetid://9058616635", "rbxassetid://1988476846", "rbxassetid://690572276"}
local function frames_until_loaded(s, maxs)
  local f, t0 = 0, os.clock()
  while not s.IsLoaded and os.clock() - t0 < maxs do RS.Heartbeat:Wait(); f += 1 end
  return f, os.clock() - t0
end
local holder = Instance.new("Part"); holder.Anchored = true; holder.CanCollide = false; holder.Transparency = 1
holder.Position = Vector3.new(0, -400, 0); holder.Parent = workspace
for _, id in ids do
  local ok, e = pcall(function()
    local st0 = CP:GetAssetFetchStatus(id).Name
    local a = Instance.new("Sound"); a.Volume = 0; a.SoundId = id
    local ld0 = a.IsLoaded
    a.Parent = holder
    local ld1 = a.IsLoaded
    local f1, s1 = frames_until_loaded(a, 10)
    local b = Instance.new("Sound"); b.Volume = 0; b.SoundId = id; b.Parent = holder
    local bl = b.IsLoaded
    a:Destroy()
    local c = Instance.new("Sound"); c.Volume = 0; c.SoundId = id
    b:Destroy()
    c.Parent = holder
    local cl = c.IsLoaded
    local f3, s3 = frames_until_loaded(c, 10)
    emit(string.format("L %s st0=%s ld0=%s ldAtParent=%s first=%df/%.3fs tl=%.3f heldTwinAtParent=%s afterHoldersGone atParent=%s then %df/%.3fs", id, st0, tostring(ld0), tostring(ld1), f1, s1, c.TimeLength, tostring(bl), tostring(cl), f3, s3))
    c:Destroy()
  end)
  if not ok then emit("LERR " .. id .. " " .. tostring(e)) end
end
-- GC of Loaded:Wait() threads on Sounds that never load.
local GCW = setmetatable({}, { __mode = "v" })
local function fullGC(maxSec)
  local cycles, t0 = 0, os.clock()
  for _ = 1, 3 do
    GCW.sentinel = {}
    local junk = {}
    while GCW.sentinel ~= nil and os.clock() - t0 < maxSec do
      for i = 1, 2000 do junk[i] = {i} end
      junk = {}
      if os.clock() - t0 > 0 then RS.Heartbeat:Wait() end
    end
    if GCW.sentinel ~= nil then break end
    cycles += 1
  end
  return cycles, os.clock() - t0
end
local weak = setmetatable({}, { __mode = "v" })
local function waiter(s)
  return task.spawn(function()
    local keep = s
    if not keep.IsLoaded then keep.Loaded:Wait() end
    keep.Name = "loaded"
  end)
end
local N = 200
for i = 1, N do
  -- D: Sound in a nil part (never loads), part destroyed.
  local p = Instance.new("Part"); local s = Instance.new("Sound"); s.SoundId = ids[1]; s.Parent = p
  weak["D" .. i] = waiter(s); weak["Ds" .. i] = s; p:Destroy()
  -- U: same, part left unparented (never loads, never destroyed).
  local p2 = Instance.new("Part"); local s2 = Instance.new("Sound"); s2.SoundId = ids[1]; s2.Parent = p2
  weak["U" .. i] = waiter(s2); weak["Us" .. i] = s2
  -- S: Sound destroyed directly.
  local s3 = Instance.new("Sound"); s3.SoundId = ids[1]
  weak["S" .. i] = waiter(s3); weak["Ss" .. i] = s3; s3:Destroy()
end
local function count(prefix)
  local n = 0
  for i = 1, N do if weak[prefix .. i] ~= nil then n += 1 end end
  return n
end
emit(string.format("G0 D=%d/%d Ds=%d U=%d Us=%d S=%d Ss=%d", count("D"), N, count("Ds"), count("U"), count("Us"), count("S"), count("Ss")))
local cyc, secs = fullGC(40)
emit(string.format("G1 cycles=%d secs=%.1f D=%d/%d Ds=%d U=%d Us=%d S=%d Ss=%d", cyc, secs, count("D"), N, count("Ds"), count("U"), count("Us"), count("S"), count("Ss")))
holder:Destroy()
emit("DONE")
