// The input helpers: the Luau they send and how they read the answer, path
// and key parsing, Luau string escaping.
import assert from "node:assert/strict";
import { after, before, beforeEach, describe, test } from "node:test";
import { ExecutionError, Rove, keyName, luauString, luauToJs, parsePath } from "../../dist/esm/index.js";
import { KEY, job, startMock } from "../helpers/mock.mjs";

let mock;
before(async () => {
  mock = await startMock();
});
after(async () => {
  await mock.close();
});
beforeEach(() => mock.reset());

/** Reads a Luau string literal made of printable ASCII and \ddd escapes back into text. */
function unluau(lit) {
  assert.ok(lit.startsWith('"') && lit.endsWith('"'));
  const bytes = [];
  for (let i = 1; i < lit.length - 1; i++) {
    if (lit[i] === "\\") {
      bytes.push(Number(lit.slice(i + 1, i + 4)));
      i += 3;
    } else bytes.push(lit.charCodeAt(i));
  }
  return new TextDecoder().decode(new Uint8Array(bytes));
}

/** The ARGS a helper script carries. */
function argsOf(source) {
  const m = /JSONDecode\(("(?:[^"\\]|\\\d{3})*")\)/.exec(source);
  assert.ok(m, "the script decodes its ARGS");
  return JSON.parse(unluau(m[1]));
}

describe("luauString", () => {
  test("only printable ASCII stays; everything else is a 3-digit escape", () => {
    const s = 'say "hi"\\ \n\t\u0000 é ☃ 😀 ]]--[[ 1';
    const lit = luauString(s);
    assert.match(lit, /^"[\x20-\x7e]*"$/);
    assert.ok(!lit.slice(1, -1).includes('"'));
    assert.equal(unluau(lit), s);
    assert.equal(luauString(""), '""');
    assert.equal(luauString("\\1"), '"\\0921"');
  });
});

describe("luauToJs", () => {
  test("exact conversions only", () => {
    assert.equal(luauToJs({ type: "number", value: "42" }), 42);
    assert.equal(luauToJs({ type: "number", value: "-0.5" }), -0.5);
    assert.equal(luauToJs({ type: "number", value: "inf" }), Infinity);
    assert.ok(Number.isNaN(luauToJs({ type: "number", value: "nan" })));
    assert.equal(luauToJs({ type: "boolean", value: "false" }), false);
    assert.equal(luauToJs({ type: "nil", value: "nil" }), null);
    assert.equal(luauToJs({ type: "string", value: "two words %" }), "two words %");
    assert.equal(luauToJs({ type: "Vector3", value: "1, 2, 3" }), "1, 2, 3");
  });
});

describe("parsePath", () => {
  test("dots, brackets, :GetService and friends, #n", () => {
    assert.deepEqual(parsePath("PlayerGui.Menu.Play"), ["PlayerGui", "Menu", "Play"]);
    assert.deepEqual(parsePath('PlayerGui["Main Menu"][\'Play "Now"\'].X'), ["PlayerGui", "Main Menu", 'Play "Now"', "X"]);
    assert.deepEqual(parsePath('game:GetService("Players").LocalPlayer.PlayerGui:WaitForChild("Shop", 5).Buy'), ["game", "Players", "LocalPlayer", "PlayerGui", "Shop", "Buy"]);
    assert.deepEqual(parsePath("Workspace.Gates.Gate#2"), ["Workspace", "Gates", "Gate#2"]);
    assert.deepEqual(parsePath('["a.b"].c'), ["a.b", "c"]);
    assert.deepEqual(parsePath(["PlayerGui", "a.b"]), ["PlayerGui", "a.b"]);
    assert.throws(() => parsePath(""), TypeError);
    assert.throws(() => parsePath('PlayerGui["x'), TypeError);
    assert.throws(() => parsePath("a:Destroy()"), TypeError);
    assert.throws(() => parsePath([]), TypeError);
  });
});

describe("keyName", () => {
  test("aliases and KeyCode names", () => {
    assert.equal(keyName("w"), "W");
    assert.equal(keyName("space"), "Space");
    assert.equal(keyName(" "), "Space");
    assert.equal(keyName("Enter"), "Return");
    assert.equal(keyName("shift"), "LeftShift");
    assert.equal(keyName("1"), "One");
    assert.equal(keyName("f5"), "F5");
    assert.equal(keyName("Enum.KeyCode.Q"), "Q");
    assert.equal(keyName("LeftControl"), "LeftControl");
    assert.equal(keyName("ButtonA"), "ButtonA");
    assert.throws(() => keyName(""), TypeError);
  });
});

describe("helpers on a client handle", () => {
  const rove = () => new Rove({ apiKey: KEY, baseUrl: mock.url, maxRetries: 0 });
  /** Answers every /execute with `result` as the returned JSON string, and records the scripts. */
  function answer(result) {
    const sent = [];
    mock.route("POST", "/api/v1/execute", ({ body }) => {
      sent.push(body);
      const j = job("job_1111111111111111", Array.isArray(body.clients) ? body.clients : [body.clients]);
      j.clients[0].values = [{ type: "string", value: JSON.stringify(result) }];
      return { status: 200, body: j };
    });
    return sent;
  }

  test("pressKey / holdKey / releaseKey", async () => {
    const sent = answer({ keys: ["E"], mode: "tap", hold: 0.25 });
    const bot = rove().client(3);
    const r = await bot.pressKey("e", { hold: 250 });
    assert.deepEqual(r, { keys: ["E"], mode: "tap", hold: 0.25 });
    assert.deepEqual(sent[0].clients, [3]);
    assert.match(sent[0].source, /^-- rove-sdk: press E\n/);
    assert.deepEqual(argsOf(sent[0].source), { keys: ["E"], mode: "tap", hold: 0.25 });
    assert.match(sent[0].source, /VIM:SendKeyEvent\(true, c, false, game\)/);
    await bot.pressKey(["shift", "w"]);
    assert.deepEqual(argsOf(sent[1].source).keys, ["LeftShift", "W"]);
    await bot.holdKey("w");
    assert.equal(argsOf(sent[2].source).mode, "down");
    // releaseAllKeys asks the client which keys are down, so it also lets go of keys another handle held.
    await rove().client(3).releaseAllKeys();
    assert.deepEqual(argsOf(sent[3].source), { keys: [], mode: "all", hold: 0 });
    assert.match(sent[3].source, /UIS:GetKeysPressed\(\)/);
    await bot.releaseKey("w");
    assert.deepEqual(argsOf(sent[4].source), { keys: ["W"], mode: "up", hold: 0 });
    assert.equal(sent.length, 5);
  });

  test("move maps directions to WASD and holds them for the duration", async () => {
    const sent = answer({ keys: ["W", "D"], seconds: 1.5, from: [0, 3, 0], to: [10, 3, -10], distance: 14.1, peak: 14.1, moved: 14.1, walk_speed: 16 });
    const r = await rove().client(1).move(["forward", "right"], 1500);
    assert.equal(r.distance, 14.1);
    assert.equal(r.pulled_back, false, "a missing pulled_back reads as false");
    assert.deepEqual(argsOf(sent[0].source), { keys: ["W", "D"], seconds: 1.5, settle: 0.75 });
    assert.ok(sent[0].timeout >= 17, "the run may take the duration, the settle time and slack");
    await rove().client(1).move("back", 500, { settle: 0 });
    assert.deepEqual(argsOf(sent[1].source), { keys: ["S"], seconds: 0.5, settle: 0 });
    await assert.rejects(rove().client(1).move("forward", 500, { settle: -1 }), TypeError);
  });

  test("jump, walkTo, lookAt, turn send their arguments", async () => {
    const sent = answer({ ok: true });
    const bot = rove().client(1);
    await bot.jump();
    assert.deepEqual(argsOf(sent[0].source), { via: "key", wait: true, hold: 0.1 });
    await bot.jump({ via: "humanoid", wait: false, hold: 0 });
    assert.deepEqual(argsOf(sent[1].source), { via: "humanoid", wait: false, hold: 0 });
    await bot.walkTo([1, 2, 3], { timeout: 20_000, within: 4, jump: false });
    assert.deepEqual(argsOf(sent[2].source), { target: [1, 2, 3], timeout: 20, within: 4, jump: false, settle: 0.75 });
    await bot.walkTo({ x: 5, y: 6, z: 7 });
    assert.deepEqual(argsOf(sent[3].source).target, [5, 6, 7]);
    await bot.walkTo('Workspace["Shop Door"]');
    assert.deepEqual(argsOf(sent[4].source).target, ["Workspace", "Shop Door"]);
    await bot.lookAt([0, 0, 10], { camera: false });
    assert.deepEqual(argsOf(sent[5].source), { target: [0, 0, 10], camera: false });
    await bot.turn(-90);
    assert.deepEqual(argsOf(sent[6].source), { degrees: -90, camera: true });
    await assert.rejects(bot.walkTo([1, 2]), TypeError);
    await assert.rejects(bot.turn(NaN), TypeError);
  });

  test("clickAt, tap and clickGui", async () => {
    const sent = answer({ x: 10, y: 20, gui: "Players.p.PlayerGui.Menu.Play", fired: [{ signal: "Activated", handlers: 1, ok: true }], input: true });
    const bot = rove().client(1);
    const r = await bot.clickAt(10, 20, { button: "right", hold: 100 });
    assert.equal(r.gui, "Players.p.PlayerGui.Menu.Play");
    assert.deepEqual(argsOf(sent[0].source), { x: 10, y: 20, button: 1, hold: 0.1, gui: true, touch: false });
    await bot.tap(5, 6, { gui: false });
    assert.deepEqual(argsOf(sent[1].source), { x: 5, y: 6, button: 0, hold: 0, gui: false, touch: true });
    await bot.clickGui('PlayerGui.Menu["Play Button"]', { timeout: 2000, force: true });
    assert.deepEqual(argsOf(sent[2].source), { path: ["PlayerGui", "Menu", "Play Button"], timeout: 2, force: true, hold: 0 });
    await assert.rejects(bot.clickAt(1, 2, { button: "side" }), TypeError);
  });

  test("a Luau error in a helper is an ExecutionError with the message", async () => {
    mock.route("POST", "/api/v1/execute", ({ body }) => {
      const j = job("job_2222222222222222", body.clients);
      j.clients[0] = { client: 1, status: "error", values: [], error: "The character isn't there (not spawned yet, or dead)", output: [], output_truncated: false };
      return { status: 200, body: j };
    });
    const e = await rove().client(1).jump().catch((x) => x);
    assert.ok(e instanceof ExecutionError);
    assert.match(e.message, /character isn't there/);
  });

  test("a client that isn't running: ExecutionError with status not_running", async () => {
    mock.route("POST", "/api/v1/execute", ({ body }) => {
      const j = job("job_3333333333333333", body.clients);
      j.clients[0] = { client: 1, status: "not_running", values: [], error: null, output: [], output_truncated: false };
      return { status: 200, body: j };
    });
    const e = await rove().client(1).pressKey("E").catch((x) => x);
    assert.ok(e instanceof ExecutionError);
    assert.equal(e.failures[0].status, "not_running");
  });
});
