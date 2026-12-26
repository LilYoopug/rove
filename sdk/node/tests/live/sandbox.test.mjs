// End to end against a real Rove server, with sandbox clients (no Roblox
// account needed). Skipped unless ROVE_TEST_URL and ROVE_TEST_KEY are set.
// Use a test server: it launches, stops and removes clients and webhooks.
//
//   ROVE_TEST_URL=https://your-test-server/api/v1 ROVE_TEST_KEY=rove_... npm run test:live
//
// (add ROVE_TEST_ACCOUNT=<account label or user id> for the game tests in game.test.mjs)
//
// ROVE_TEST_WEBHOOK_HOST (default 127.0.0.1) is where the server can reach
// this machine for webhook deliveries; production only delivers to public
// https addresses, so those checks are skipped unless the server takes http.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { after, before, describe, test } from "node:test";
import {
  ConflictError,
  ExecutionError,
  JobTimeoutError,
  NotFoundError,
  RejectedError,
  Rove,
  ValidationError,
  verifyWebhook,
} from "../../dist/esm/index.js";

const URL_ = process.env.ROVE_TEST_URL;
const KEY = process.env.ROVE_TEST_KEY;
const skip = !URL_ || !KEY ? "set ROVE_TEST_URL and ROVE_TEST_KEY to run the live tests" : false;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

describe("live: sandbox clients end to end", { skip, timeout: 600_000 }, () => {
  let rove;
  let bot;
  const streams = [];

  before(async () => {
    rove = new Rove({ apiKey: KEY, baseUrl: URL_, maxRetries: 4 });
    const s = await rove.status();
    assert.equal(s.session.active, true, "the key's session must be active (open the web app, or relink the test server)");
    // Start clean: stop and remove what an earlier run may have left.
    await rove.clients.stopAll();
    await sleep(500);
    for (let i = 0; i < 20 && (await rove.clients.list()).some((c) => c.ended_at === null); i++) await sleep(500);
    await rove.clients.removeEnded();
  });

  after(async () => {
    for (const s of streams) await s.close();
    if (rove) {
      await rove.clients.stopAll().catch(() => {});
      await sleep(7000);
      await rove.clients.removeEnded().catch(() => {});
    }
  });

  test("index and status", async () => {
    const idx = await rove.index();
    assert.equal(idx.version, 1);
    const s = await rove.status();
    assert.deepEqual(Object.keys(s).sort(), ["key", "server", "session", "user"]);
    assert.ok(s.key.scopes.includes("read"));
    assert.equal(typeof s.server.max_clients, "number");
  });

  test("launchAndWait a sandbox; its shape", async () => {
    const [h] = await rove.clients.launchAndWait({ sandbox: true }, { timeout: 120_000 });
    bot = h;
    const c = await bot.get();
    assert.equal(c.state, "ready");
    assert.equal(c.sandbox, true);
    assert.equal(c.account, null);
    assert.equal(c.game.name, "Local sandbox");
    assert.equal(c.luau_ready, true);
  });

  test("event streams (builtin and global WebSocket) see hello, session, clients, pong", async () => {
    const transports = typeof globalThis.WebSocket === "function" ? ["builtin", "global"] : ["builtin"];
    for (const webSocket of transports) {
      const s = rove.events.connect({ webSocket });
      streams.push(s);
      const hello = await s.ready;
      assert.equal(hello.type, "hello");
      // ready waits for the greeting's clients snapshot
      assert.ok(s.clients.some((c) => c.id === bot.id), `${webSocket}: the snapshot has the sandbox`);
      s.ping();
      await s.waitFor((e) => e.type === "pong", { timeout: 5000 });
    }
  });

  test("execute: values, output, runtime and compile errors", async () => {
    const job = await rove.execute('print("hello from the sdk")\nwarn("careful")\nreturn 6 * 7, "two words %", nil, true', { clients: [bot.id] });
    assert.equal(job.state, "done");
    const run = job.clients[0];
    assert.equal(run.status, "ok");
    assert.deepEqual(run.values, [
      { type: "number", value: "42" },
      { type: "string", value: "two words %" },
      { type: "nil", value: "nil" },
      { type: "boolean", value: "true" },
    ]);
    assert.ok(run.output.some((l) => l.level === "print" && l.text === "hello from the sdk"));
    assert.ok(run.output.some((l) => l.level === "warn" && l.text === "careful"));
    assert.deepEqual(await bot.eval("return 1 + 1, 'x', false"), [2, "x", false]);
    const err = await rove.execute("local t = nil\nreturn t.x", { clients: [bot.id] });
    assert.equal(err.clients[0].status, "error");
    assert.match(err.clients[0].error, /^script:2:/);
    await assert.rejects(bot.eval("return ("), (e) => e instanceof ExecutionError && /script:1/.test(e.failures[0].error));
  });

  test("execute: wait:false, then jobs.wait; a short timeout throws JobTimeoutError", async () => {
    const started = await rove.execute('task.wait(2)\nprint("late line")\nreturn "late"', { clients: [bot.id], wait: false });
    assert.equal(started.state, "running");
    const done = await rove.jobs.wait(started.job, { timeout: 30_000 });
    assert.equal(done.clients[0].values[0].value, "late");
    assert.ok(done.clients[0].output.some((l) => l.text === "late line"));
    const e = await rove.execute("task.wait(3)\nreturn 1", { clients: [bot.id], timeout: 500 }).catch((x) => x);
    assert.ok(e instanceof JobTimeoutError, String(e));
    const later = await rove.jobs.wait(e.job, { timeout: 30_000 });
    assert.equal(later.clients[0].values[0].value, "1");
  });

  test("execute longer than the server's 60 s wait is followed by polling", { timeout: 120_000 }, async () => {
    const job = await rove.execute("task.wait(62)\nreturn 'slow'", { clients: [bot.id], timeout: 90_000 });
    assert.equal(job.state, "done");
    assert.equal(job.clients[0].values[0].value, "slow");
  });

  test("logs: list, iterate, search, follow", async () => {
    await bot.eval('for i = 1, 5 do print("log line " .. i) end');
    await sleep(500);
    const page = await rove.logs.list({ client: bot.id, limit: 2 });
    assert.ok(page.lines.length <= 2);
    assert.equal(page.more, true);
    const all = [];
    for await (const l of rove.logs.iterate({ client: bot.id, pageSize: 3 })) all.push(l);
    assert.ok(all.some((l) => l.text === "log line 5"));
    assert.equal(new Set(all.map((l) => l.seq)).size, all.length);
    const hits = await rove.logs.search("log line", { client: bot.id });
    assert.equal(hits.search, true);
    assert.equal(hits.more, null);
    assert.ok(hits.lines.length >= 5);
    const ac = new AbortController();
    const followed = [];
    const following = (async () => {
      for await (const l of bot.followLogs({ interval: 300, signal: ac.signal })) {
        followed.push(l.text);
        if (l.text === "followed 2") ac.abort();
      }
    })();
    await sleep(800);
    await bot.eval('print("followed 1") print("followed 2")');
    await following;
    assert.deepEqual(followed.filter((t) => t.startsWith("followed")), ["followed 1", "followed 2"]);
  });

  test("webhooks: create, list, test ping, verified job and client deliveries, remove", async (t) => {
    const host = process.env.ROVE_TEST_WEBHOOK_HOST ?? "127.0.0.1";
    const got = [];
    let secret = "";
    const rx = createServer((req, res) => {
      const chunks = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => {
        const body = Buffer.concat(chunks);
        let delivery = null;
        let error = null;
        try {
          delivery = verifyWebhook({ body, headers: req.headers, secret });
        } catch (e) {
          error = e;
        }
        got.push({ event: req.headers["x-rove-event"], delivery, error });
        res.writeHead(200).end("ok");
      });
    });
    await new Promise((r) => rx.listen(0, host === "127.0.0.1" ? "127.0.0.1" : "0.0.0.0", r));
    const url = `http://${host}:${rx.address().port}/rove`;
    try {
      let hook;
      try {
        hook = await rove.webhooks.create({ url });
      } catch (e) {
        if (e.status === 400 && /https|public/.test(e.message)) {
          t.skip("this server delivers only to public https addresses");
          return;
        }
        throw e;
      }
      secret = hook.secret;
      assert.match(secret, /^whsec_[0-9a-f]{48}$/);
      const list = await rove.webhooks.list();
      assert.ok(list.webhooks.some((h) => h.id === hook.id && !("secret" in h)));
      const ping = await rove.webhooks.test(hook.id);
      assert.equal(ping.delivered, true);
      assert.equal(ping.status, 200);
      await sleep(300);
      const p = got.find((g) => g.event === "ping");
      assert.ok(p && !p.error, String(p?.error));
      assert.equal(p.delivery.data.webhook, hook.id);
      // A job delivery, and client deliveries for a client's whole life.
      await sleep(3500); // the first poll after the webhook exists only records
      await bot.eval("return 'for the webhook'");
      const [other] = await rove.clients.launchAndWait({ sandbox: true }, { timeout: 120_000 });
      // Client deliveries come from a poll every 3 s, and changes between two
      // polls merge: let one poll see it running before stopping it.
      const seen = () => got.some((g) => g.event === "client" && g.delivery?.data.client.id === other.id);
      for (let i = 0; i < 20 && !seen(); i++) await sleep(500);
      await other.stop();
      for (let i = 0; i < 40 && !got.some((g) => g.event === "client" && g.delivery?.data.client.id === other.id && g.delivery.data.change === "ended"); i++) await sleep(500);
      const jobs = got.filter((g) => g.event === "job");
      assert.ok(jobs.length >= 1 && jobs.every((g) => !g.error), "job deliveries verify");
      const changes = got.filter((g) => g.event === "client" && g.delivery?.data.client.id === other.id).map((g) => g.delivery.data.change);
      assert.ok(changes.includes("added") && changes.includes("ended"), `client changes: ${changes}`);
      assert.ok(got.every((g) => !g.error), "every delivery verifies");
      await rove.webhooks.remove(hook.id);
      await assert.rejects(rove.webhooks.remove(hook.id), (e) => e instanceof NotFoundError && e.code === "webhook_not_found");
    } finally {
      rx.close();
    }
  });

  test("errors: unknown client, rejoin a sandbox, remove a running client, stop all with none", async () => {
    await assert.rejects(rove.clients.get(999_999), (e) => e instanceof NotFoundError && e.code === "client_not_found");
    await assert.rejects(bot.rejoin(), (e) => e instanceof RejectedError && /sandbox/.test(e.message));
    await assert.rejects(bot.remove(), (e) => e instanceof ConflictError && e.code === "client_running");
    await assert.rejects(rove.clients.launch({ sandbox: 0 }), ValidationError);
    await assert.rejects(rove.execute("return 1", { clients: [999_999] }), (e) => e instanceof NotFoundError && e.code === "client_not_found");
  });

  test("input helpers in a sandbox: keys, clicks on a GUI button by path and position", async () => {
    await bot.eval(`
      local sg = Instance.new("ScreenGui") sg.Name = "SdkLive" sg.Parent = game.Players.LocalPlayer.PlayerGui
      local b = Instance.new("TextButton") b.Name = "Play Button" b.Size = UDim2.fromOffset(200, 100) b.Position = UDim2.fromOffset(300, 200) b.Parent = sg
      _G.sdkClicks = 0
      b.Activated:Connect(function(io) _G.sdkClicks += 1 _G.sdkInput = io and io.UserInputType.Name end)
      local UIS = game:GetService("UserInputService")
      _G.sdkKeys = {}
      UIS.InputBegan:Connect(function(io) if io.UserInputType == Enum.UserInputType.Keyboard then table.insert(_G.sdkKeys, io.KeyCode.Name) end end)
    `);
    const k = await bot.pressKey("e");
    assert.deepEqual(k.keys, ["E"]);
    await bot.holdKey("q");
    await bot.releaseKey("q");
    assert.deepEqual(await bot.eval("return table.concat(_G.sdkKeys, ',')"), ["E,Q"]);
    const r = await bot.clickGui('PlayerGui.SdkLive["Play Button"]');
    assert.match(r.gui, /SdkLive\.Play Button$/);
    assert.ok(r.fired.find((f) => f.signal === "Activated" && f.handlers === 1 && f.ok));
    const at = await bot.clickAt(400, 250 + 58);
    assert.match(at.gui ?? "", /Play Button$/);
    assert.deepEqual(await bot.eval("return _G.sdkClicks, _G.sdkInput"), [2, "MouseButton1"]);
    const nothing = await bot.clickAt(5, 1000);
    assert.equal(nothing.gui, null);
    assert.equal(nothing.input, true);
    await assert.rejects(bot.clickGui("PlayerGui.Nope", { timeout: 200 }), (e) => e instanceof ExecutionError && /No Nope/.test(e.message));
  });

  test("MCP with the same key: tools/list and rove_status", async () => {
    const tools = await rove.mcp.listTools();
    assert.ok(tools.length >= 50);
    const r = await rove.mcp.callTool("rove_status");
    assert.equal(r.isError, false);
    assert.equal(r.structuredContent.session.active, true);
  });

  test("stop, the end event, stopAll with none running, remove", async () => {
    const s = rove.events.connect({ kinds: ["client"], clients: [bot.id] });
    streams.push(s);
    await s.ready;
    const ended = s.waitFor((e) => e.type === "client" && e.change === "ended", { timeout: 30_000 });
    assert.deepEqual(await bot.stop(), [bot.id]);
    const e = await ended;
    assert.equal(e.client.state, "ended");
    for (let i = 0; i < 30 && (await rove.clients.list()).some((c) => c.ended_at === null); i++) await sleep(500);
    assert.deepEqual(await rove.clients.stopAll(), []);
    await assert.rejects(rove.clients.stop("all"), (x) => x instanceof ConflictError && x.code === "no_clients");
    const removed = s.waitFor((x) => x.type === "client" && x.change === "removed", { timeout: 15_000 });
    await bot.remove();
    await removed;
    await assert.rejects(bot.get(), NotFoundError);
  });
});
