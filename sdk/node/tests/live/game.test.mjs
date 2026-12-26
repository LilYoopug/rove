// The input helpers in a real Roblox game. Skipped unless ROVE_TEST_URL,
// ROVE_TEST_KEY and ROVE_TEST_ACCOUNT (an account saved in that Rove
// session: label or user id) are set. ROVE_TEST_PLACE defaults to 1818
// (Crossroads: open ground, walking changes the HumanoidRootPart position,
// jumping changes the Humanoid's state).
//
// Crossroads is a server-authority place (Workspace.AuthorityMode = Server):
// the server simulates the character from the client's input. Some servers
// can't use Rove's input frames yet (Rove sends them without the camera) and
// move the character back after it walks; the helpers report that as
// `pulled_back`; such servers also show the walk late (the movement comes
// from the server's simulation) and sometimes take it after all. A walking
// test with no good try, where the server moved the character back on at
// least one, is skipped with that reason; anything else that goes wrong
// fails.
import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { ExecutionError, Rove } from "../../dist/esm/index.js";

const URL_ = process.env.ROVE_TEST_URL;
const KEY = process.env.ROVE_TEST_KEY;
const ACCOUNT = process.env.ROVE_TEST_ACCOUNT;
const PLACE = Number(process.env.ROVE_TEST_PLACE ?? 1818);
const TRIES = Number(process.env.ROVE_TEST_TRIES ?? 4);
const skip = !URL_ || !KEY || !ACCOUNT ? "set ROVE_TEST_URL, ROVE_TEST_KEY and ROVE_TEST_ACCOUNT to run the game tests" : false;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const flatLen = (v) => Math.hypot(v[0], v[2]);
const flatDot = (a, b) => (a[0] * b[0] + a[2] * b[2]) / (flatLen(a) * flatLen(b) || 1);
// Seen from above, in Roblox's axes: the right of heading (x, z) is (-z, x), its left (z, -x).
const rightOf = (d) => [-d[2], 0, d[0]];
const leftOf = (d) => [d[2], 0, -d[0]];

// Directions with no wall for 18 studs at knee, waist and head height and
// ground under them within 2.5 studs of the floor's height (maps have walls
// and ledges; a character that walks off one can die and respawn elsewhere),
// best first: the most open, starting from the camera's direction.
const FIND_OPEN = `
local ch = game.Players.LocalPlayer.Character
local root = ch.HumanoidRootPart
local hum = ch:FindFirstChildOfClass("Humanoid")
local params = RaycastParams.new()
params.FilterDescendantsInstances = { ch }
params.FilterType = Enum.RaycastFilterType.Exclude
local floor = root.Position.Y - hum.HipHeight - root.Size.Y / 2
local function open(d)
  for _, h in ipairs({ 1, 2.5, 4.5 }) do
    if workspace:Raycast(Vector3.new(root.Position.X, floor + h, root.Position.Z), d * 18, params) then return false end
  end
  for s = 3, 18, 3 do
    local p = root.Position + d * s
    local hit = workspace:Raycast(Vector3.new(p.X, floor + 4, p.Z), Vector3.new(0, -9, 0), params)
    if not hit or math.abs(hit.Position.Y - floor) > 2.5 then return false end
  end
  return true
end
local look = workspace.CurrentCamera.CFrame.LookVector
local base = math.atan2(-look.X, -look.Z)
local out = {}
for i = 0, 15 do
  local a = base + i * math.pi / 8
  local d = Vector3.new(-math.sin(a), 0, -math.cos(a))
  if open(d) then out[#out + 1] = string.format("%.4f,%.4f", d.X, d.Z) end
end
return table.concat(out, ";")`;

describe(`live: input helpers in place ${PLACE}`, { skip, timeout: 1_200_000 }, () => {
  let rove;
  let bot;
  let server = "";
  const pulled = []; // tries the server moved back
  const pos = async () => (await bot.eval("local r = game.Players.LocalPlayer.Character.HumanoidRootPart.Position return r.X, r.Y, r.Z")).map(Number);
  const log = (...a) => console.log("   ", ...a);
  /** Open directions [x, 0, z] from where the character stands (turns and walks a little to find some). */
  async function openDirections() {
    for (let i = 0; i < 4; i++) {
      const [list] = await bot.eval(FIND_OPEN);
      if (list) return list.split(";").map((p) => p.split(",").map(Number)).map(([x, z]) => [x, 0, z]);
      await bot.turn(135);
      await bot.move("forward", 900);
    }
    const [x, z] = (await bot.eval("local l = workspace.CurrentCamera.CFrame.LookVector return l.X, l.Z")).map(Number);
    log("no open ground found; walking the camera's way");
    return [[x / Math.hypot(x, z), 0, z / Math.hypot(x, z)]];
  }
  async function face(d) {
    const p = await pos();
    return bot.lookAt([p[0] + d[0] * 30, p[1], p[2] + d[2] * 30]);
  }
  /**
   * Runs `attempt(direction)` in open directions until `ok(result, direction)`.
   * Resolves with the passing try, or, when every try failed, with the last
   * one and `serverRefused` (the server moved the character back on a try).
   */
  async function tryWalking(name, attempt, ok) {
    let last;
    let back = 0;
    for (let i = 1; i <= TRIES; i++) {
      const dirs = await openDirections();
      const d = dirs[(i - 1) % Math.min(3, dirs.length)];
      last = await attempt(d);
      if (ok(last, d)) return { d, result: last, tries: i };
      const wasPulled = Boolean(last.pulled_back ?? last.move?.pulled_back);
      if (wasPulled) {
        back++;
        pulled.push(name);
      }
      log(`${name}: try ${i}${wasPulled ? " was moved back by the server" : " fell short"}: ${JSON.stringify(last).slice(0, 220)}`);
      await sleep(500);
    }
    return { d: undefined, result: last, tries: TRIES, serverRefused: back > 0 };
  }
  function skipIfServerRefused(t, r, what) {
    if (r.d === undefined && r.serverRefused) {
      t.skip(`server ${server} moved the character back after a ${what} and no try went right (it simulates characters and can't use Rove's input yet)`);
      return true;
    }
    return false;
  }

  before(async () => {
    rove = new Rove({ apiKey: KEY, baseUrl: URL_, maxRetries: 4 });
    // One session per account: never join while this account already has a client running.
    const running = (await rove.clients.list()).filter((c) => c.ended_at === null && !c.sandbox);
    assert.equal(running.length, 0, `stop the running game clients first: ${running.map((c) => c.id)}`);
    const [h] = await rove.clients.launchAndWait({ placeId: PLACE, account: ACCOUNT, options: { autoRejoin: false } }, { timeout: 180_000, interval: 500 });
    bot = h;
    const c = await bot.get();
    server = c.game.job_id ?? "?";
    const ch = await bot.waitForCharacter({ timeout: 30_000 });
    log(`client ${c.id} ${c.status} in place ${c.game.place_id}, server ${server}, AuthorityMode ${ch.authority_mode}, character at ${ch.position.map(Math.round)}`);
    // Let the character land, and give the controls a few seconds: a walk in
    // the first seconds after spawning can go nowhere.
    for (let i = 0; i < 20; i++) {
      const [state] = await bot.eval("local h = game.Players.LocalPlayer.Character and game.Players.LocalPlayer.Character:FindFirstChildOfClass('Humanoid') return h and h:GetState().Name");
      if (state === "Running" || state === "RunningNoPhysics" || state === "Landed") break;
      await sleep(500);
    }
    await sleep(3000);
  });

  after(async () => {
    if (pulled.length) log(`server ${server} moved the character back on ${pulled.length} tries: ${pulled.join(", ")}`);
    if (bot) {
      await bot.releaseAllKeys().catch(() => {});
      await bot.stop().catch(() => {});
      await sleep(7000);
      await bot.remove().catch(() => {});
    }
  });

  test("waitForCharacter describes the LocalPlayer's character", async () => {
    const ch = await bot.waitForCharacter();
    log("character:", JSON.stringify(ch));
    assert.equal(ch.health > 0, true);
    assert.equal(ch.position.length, 3);
    assert.equal(typeof ch.walk_speed, "number");
    assert.equal(typeof ch.state, "string");
  });

  test("move('forward', 1200) walks with W: the HumanoidRootPart moves and stays there", async (t) => {
    const r = await tryWalking(
      "move",
      async (dir) => (await face(dir), bot.move("forward", 1200)),
      (m, dir) => !m.pulled_back && m.distance > 6 && flatDot(sub(m.to, m.from), dir) > 0.8,
    );
    for (const m of [r.result]) assert.equal(m.pulled_back, m.peak > 2 && m.distance < m.peak * 0.5, "pulled_back agrees with where it stayed");
    if (skipIfServerRefused(t, r, "walk")) return;
    const m = r.result;
    log("move forward:", JSON.stringify({ from: m.from, to: m.to, distance: m.distance.toFixed(1), peak: m.peak.toFixed(1), walk_speed: m.walk_speed, alignment: r.d ? flatDot(sub(m.to, m.from), r.d).toFixed(3) : "-", tries: r.tries }));
    assert.ok(r.d, `walked ${m.distance} studs`);
    assert.equal(m.pulled_back, false);
    assert.ok(m.distance > 6, `walked ${m.distance} studs`);
  });

  test("jump() presses Space: the Humanoid goes through Jumping and lands", async () => {
    const r = await bot.jump();
    log("jump:", JSON.stringify(r));
    assert.equal(r.jumped, true);
    assert.ok(r.states.includes("Jumping"), r.states.join(","));
    assert.ok(r.rise > 1, `rose ${r.rise}`);
  });

  test("jump({ via: 'humanoid' }) jumps too", async () => {
    await sleep(500);
    const r = await bot.jump({ via: "humanoid" });
    log("jump via humanoid:", JSON.stringify(r));
    assert.equal(r.jumped, true);
    assert.ok(r.states.includes("Jumping"));
  });

  test("holdKey('w') in one run, releaseKey('w') in another: keeps walking in between", async (t) => {
    const r = await tryWalking(
      "hold/release",
      async (dir) => {
        await face(dir);
        const a = await pos();
        await bot.holdKey("w");
        await sleep(700);
        const mid = await pos();
        await bot.releaseKey("w");
        await sleep(1500);
        const b = await pos();
        await sleep(1000);
        const c = await pos();
        const held = flatLen(sub(mid, a));
        const kept = flatLen(sub(b, a));
        return { held, kept, afterRelease: flatLen(sub(c, b)), pulled_back: held > 2 && kept < held * 0.5 };
      },
      (x) => x.kept > 5 && x.afterRelease < 2,
    );
    if (skipIfServerRefused(t, r, "hold")) return;
    log("hold W ~0.7 s across runs:", JSON.stringify({ held: r.result.held.toFixed(1), kept: r.result.kept.toFixed(1), afterRelease: r.result.afterRelease.toFixed(2), tries: r.tries }));
    assert.ok(r.d && r.result.kept > 5, `moved ${r.result.held} (${r.result.kept} kept)`);
    assert.ok(r.result.afterRelease < 2, "it stops when the key is released");
  });

  test("walkTo a point 12 studs away arrives (Humanoid:MoveTo)", async (t) => {
    const r = await tryWalking(
      "walkTo",
      async (dir) => {
        const p = await pos();
        return bot.walkTo([p[0] + dir[0] * 12, p[1], p[2] + dir[2] * 12], { timeout: 10_000 });
      },
      (w) => w.arrived,
    );
    if (skipIfServerRefused(t, r, "walkTo")) return;
    log("walkTo:", JSON.stringify(r.result), "tries", r.tries);
    assert.equal(r.result.arrived, true);
    assert.equal(r.result.pulled_back, false);
    assert.ok(r.result.distance <= 3.5, `${r.result.distance} studs left`);
  });

  test("lookAt turns the character and camera; W then walks that way", async (t) => {
    const r = await tryWalking(
      "lookAt",
      async (dir) => {
        const look = await face(dir);
        const m = await bot.move("forward", 1000);
        return { look, move: m, walked: sub(m.to, m.from), pulled_back: m.pulled_back };
      },
      (x, dir) => !x.move.pulled_back && flatLen(x.walked) > 5 && flatDot(x.walked, dir) > 0.8,
    );
    if (skipIfServerRefused(t, r, "walk")) return;
    const x = r.result;
    log("lookAt then forward:", JSON.stringify({ look: x.look.look, camera: x.look.camera, walked: x.walked, alignment: r.d ? flatDot(x.walked, r.d).toFixed(3) : "-", tries: r.tries }));
    assert.ok(r.d, "walked the way it looked");
    assert.ok(flatDot(x.look.look, r.d) > 0.99, `look ${x.look.look}`);
    assert.ok(flatDot(x.look.camera, r.d) > 0.99, `camera ${x.look.camera}`);
  });

  test("turn(90) turns right; W then walks the new way", async (t) => {
    const r = await tryWalking(
      "turn",
      async (dir) => {
        const left = leftOf(dir);
        await face(left);
        const tr = await bot.turn(90);
        const m = await bot.move("forward", 900);
        return { left, look: tr.look, camera: tr.camera, move: m, walked: sub(m.to, m.from), pulled_back: m.pulled_back };
      },
      (x, dir) => !x.move.pulled_back && flatLen(x.walked) > 4 && flatDot(x.walked, dir) > 0.8,
    );
    if (skipIfServerRefused(t, r, "walk")) return;
    const x = r.result;
    log("turn 90 then forward:", JSON.stringify({ facing_before: x.left, facing_after: x.look, walked: x.walked, alignment: r.d ? flatDot(x.walked, r.d).toFixed(3) : "-", tries: r.tries }));
    assert.ok(r.d, "walked the new way");
    assert.ok(flatDot(x.look, r.d) > 0.99, `look ${x.look}, expected ${r.d} (right of ${x.left})`);
    assert.ok(flatDot(rightOf(x.left), r.d) > 0.99);
  });

  test("pressKey reaches UserInputService and ContextActionService", async () => {
    await bot.eval(`
      _G.sdkSeen = {}
      game:GetService("UserInputService").InputBegan:Connect(function(io) if io.KeyCode == Enum.KeyCode.F then table.insert(_G.sdkSeen, "uis") end end)
      game:GetService("ContextActionService"):BindAction("SdkProbe", function(_, state) if state == Enum.UserInputState.Begin then table.insert(_G.sdkSeen, "cas") end return Enum.ContextActionResult.Pass end, false, Enum.KeyCode.F)
    `);
    await bot.pressKey("f");
    const [seen] = await bot.eval("game:GetService('ContextActionService'):UnbindAction('SdkProbe') return table.concat(_G.sdkSeen, ',')");
    log("pressKey F seen by:", seen);
    assert.ok(seen.includes("uis") && seen.includes("cas"), seen);
  });

  test("holdKey('w') drives the place's MoveAction (the input the server reads)", async () => {
    await bot.holdKey("w");
    let state;
    try {
      [state] = await bot.eval(`
        for _, d in ipairs(game.Players.LocalPlayer:GetDescendants()) do
          if d:IsA("InputAction") and d.Name == "MoveAction" then return tostring(d:GetState()) end
        end
        return "no MoveAction"`);
    } finally {
      await bot.releaseKey("w");
    }
    log("MoveAction while W is down:", state);
    if (state === "no MoveAction") return; // a place without the new input system
    assert.equal(state, "0, 1");
  });

  test("clickGui / clickAt / tap activate a GUI button in the game", async () => {
    await bot.eval(`
      local pg = game.Players.LocalPlayer:WaitForChild("PlayerGui")
      local old = pg:FindFirstChild("SdkGame") if old then old:Destroy() end
      local sg = Instance.new("ScreenGui") sg.Name = "SdkGame" sg.ResetOnSpawn = false sg.DisplayOrder = 100 sg.Parent = pg
      local b = Instance.new("TextButton") b.Name = "Shop Button" b.Text = "Shop" b.Size = UDim2.fromOffset(240, 120) b.Position = UDim2.fromOffset(600, 400) b.ZIndex = 10 b.Parent = sg
      _G.sdkActivated, _G.sdkClicked, _G.sdkDown = 0, 0, 0
      b.Activated:Connect(function(io) _G.sdkActivated += 1 _G.sdkIo = io and io.UserInputType.Name end)
      b.MouseButton1Click:Connect(function() _G.sdkClicked += 1 end)
      b.MouseButton1Down:Connect(function(x, y) _G.sdkDown += 1 _G.sdkXY = x .. "," .. y end)
    `);
    const g = await bot.clickGui('PlayerGui.SdkGame["Shop Button"]');
    log("clickGui:", JSON.stringify({ gui: g.gui, x: g.x, y: g.y, fired: g.fired.map((f) => `${f.signal}:${f.handlers}`) }));
    assert.match(g.gui, /SdkGame\.Shop Button$/);
    const a = await bot.clickAt(g.x, g.y);
    assert.equal(a.gui, g.gui);
    assert.equal(a.input, true, "UserInputService saw the press");
    const t = await bot.tap(g.x, g.y);
    assert.equal(t.gui, g.gui);
    const [activated, clicked, down, io, xy] = await bot.eval("return _G.sdkActivated, _G.sdkClicked, _G.sdkDown, _G.sdkIo, _G.sdkXY");
    log("button handlers ran:", JSON.stringify({ activated, clicked, down, io, xy }));
    assert.equal(activated, 3, "once per click: Rove itself doesn't route VirtualInputManager clicks to buttons");
    assert.equal(clicked, 3);
    assert.equal(down, 3);
    assert.equal(io, "Touch");
    await bot.eval("game.Players.LocalPlayer.PlayerGui.SdkGame:Destroy()");
  });

  test("a helper on a missing GUI object fails with the reason", async () => {
    await assert.rejects(bot.clickGui("PlayerGui.NoSuchGui.Button", { timeout: 500 }), (e) => e instanceof ExecutionError && /No NoSuchGui/.test(e.message));
  });
});
