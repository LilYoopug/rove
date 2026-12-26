// Every resource method: the request it makes, what it gives back, and the
// checks it makes before sending.
import assert from "node:assert/strict";
import { after, before, beforeEach, describe, test } from "node:test";
import {
  ClientEndedError,
  ClientHandle,
  ConflictError,
  ExecutionError,
  ForbiddenError,
  JobTimeoutError,
  NotFoundError,
  Rove,
  TimeoutError,
  ValidationError,
  matchAccount,
} from "../../dist/esm/index.js";
import { KEY, client, job, startMock } from "../helpers/mock.mjs";

let mock;
before(async () => {
  mock = await startMock();
});
after(async () => {
  await mock.close();
});
beforeEach(() => mock.reset());

const rove = (o = {}) => new Rove({ apiKey: KEY, baseUrl: mock.url, maxRetries: 0, ...o });

describe("status", () => {
  test("GET /status", async () => {
    const s = await rove().status();
    assert.equal(s.session.active, true);
    assert.equal(s.key.id, "0123456789ab");
    assert.equal(mock.last("GET").path, "/api/v1/status");
  });
});

describe("clients", () => {
  test("list and get", async () => {
    mock.state.clients.set(1, client(1));
    mock.state.clients.set(2, client(2, { state: "starting" }));
    const list = await rove().clients.list();
    assert.deepEqual(list.map((c) => c.id), [1, 2]);
    const c = await rove().clients.get(2);
    assert.equal(c.state, "starting");
    assert.equal(mock.last("GET").path, "/api/v1/clients/2");
    const e = await rove().clients.get(9).catch((x) => x);
    assert.ok(e instanceof NotFoundError);
    assert.equal(e.code, "client_not_found");
    await assert.rejects(rove().clients.get(-1), ValidationError);
    await assert.rejects(rove().clients.get(1.5), ValidationError);
  });

  test("launch: sandbox, game, every option", async () => {
    let r = await rove().clients.launch({ sandbox: true });
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, { sandbox: true });
    assert.equal(r.expected, 1);
    assert.equal(r.batch, "abcdef0123");
    r = await rove().clients.launch({ sandbox: 2, options: { physics: false, endless: false, minutes: 5, lightweight: true, luaMemoryMib: 128 } });
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, { sandbox: 2, options: { endless: false, physics: false, lightweight: true, minutes: 5, lua_memory_mib: 128 } });
    await rove().clients.launch({
      placeId: 1818,
      accounts: ["Main", 123456789, " "],
      jobId: "AAAAAAAA-bbbb-cccc-dddd-eeeeeeeeeeee",
      serverMode: "same",
      staggerSeconds: 10,
      options: { autoRejoin: false },
    });
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, {
      options: { auto_rejoin: false },
      place_id: 1818,
      accounts: ["Main", 123456789],
      job_id: "AAAAAAAA-bbbb-cccc-dddd-eeeeeeeeeeee",
      server_mode: "same",
      stagger_seconds: 10,
    });
    await rove().clients.launch({ placeId: 1818, account: 42 });
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, { place_id: 1818, account: 42 });
  });

  test("launch is checked before it spends a launch token", async () => {
    const bad = [
      [{ sandbox: 0 }, "sandbox is true or a count from 1 to 8"],
      [{ sandbox: 9 }, "sandbox is true or a count from 1 to 8"],
      [{ sandbox: 1.5 }, "sandbox is true or a count from 1 to 8"],
      [{ sandbox: "yes" }, "sandbox is true or a count"],
      [{ sandbox: true, placeId: 1818 }, "A sandbox runs no game"],
      [{ placeId: 1818 }, "Say which account"],
      [{ account: "x" }, "Say which game"],
      [{ placeId: "1818", account: "x" }, "Say which game"],
      [{ placeId: 1818, account: "x", accounts: ["y"] }, "not both"],
      [{ placeId: 1818, accounts: Array.from({ length: 21 }, (_, i) => `a${i}`) }, "At most 20 accounts"],
      [{ placeId: 1818, account: "x", jobId: "nope" }, "job_id is a server id"],
      [{ placeId: 1818, account: "x", serverMode: "near" }, "server_mode is any, same or spread"],
      [{ sandbox: true, options: { minutes: 0 } }, "options.minutes is 1 to 60"],
      [{ sandbox: true, options: { minutes: 61, endless: true } }, "options.minutes is 1 to 60"],
      [{ sandbox: true, options: { luaMemoryMib: 4 } }, "options.lua_memory_mib is 8 to 512"],
      [{ sandbox: true, options: { physics: "no" } }, "options.physics is true or false"],
      [{ placeId: 1818, account: "x", staggerSeconds: -1 }, "staggerSeconds"],
    ];
    for (const [params, text] of bad) {
      const e = await rove().clients.launch(params).catch((x) => x);
      assert.ok(e instanceof ValidationError, `${JSON.stringify(params)} -> ${e}`);
      assert.ok(e.message.includes(text), `${JSON.stringify(params)}: ${e.message}`);
      assert.equal(e.status, undefined);
    }
    assert.equal(mock.requests.length, 0, "nothing was sent");
  });

  test("launchAndWait waits for the new clients to be ready", async () => {
    mock.state.clients.set(1, client(1, { state: "ended", ended_at: 1 }));
    mock.state.nextId = 2;
    let polls = 0;
    mock.route("GET", "/api/v1/clients", ({ state }) => {
      polls++;
      if (polls >= 3) for (const c of state.clients.values()) if (c.id > 1) Object.assign(c, { state: "ready", luau_ready: true });
      return undefined;
    });
    const handles = await rove().clients.launchAndWait({ placeId: 1818, accounts: ["a", "b"] }, { interval: 20 });
    assert.deepEqual(handles.map((h) => h.id), [2, 3]);
    assert.ok(handles[0] instanceof ClientHandle);
  });

  test("launchAndWait: a client that fails throws ClientEndedError", async () => {
    mock.route("GET", "/api/v1/clients", ({ state }) => {
      for (const c of state.clients.values()) Object.assign(c, { state: "failed", ended_at: 5, end_reason: "The client exited (code 1)" });
      return undefined;
    });
    const e = await rove().clients.launchAndWait({ sandbox: true }, { interval: 20 }).catch((x) => x);
    assert.ok(e instanceof ClientEndedError);
    assert.equal(e.code, "client_failed");
    assert.match(e.message, /exited/);
  });

  test("waitUntilReady: ready, ended, timeout", async () => {
    mock.state.clients.set(1, client(1, { state: "starting" }));
    let n = 0;
    mock.route("GET", "/api/v1/clients/:id", ({ state }) => {
      if (++n === 3) state.clients.get(1).state = "ready";
      return undefined;
    });
    assert.equal((await rove().clients.waitUntilReady(1, { interval: 10 })).state, "ready");
    mock.state.clients.set(2, client(2, { state: "ended", ended_at: 1, end_reason: "Left the game" }));
    const e = await rove().clients.waitUntilReady(2, { interval: 10 }).catch((x) => x);
    assert.ok(e instanceof ClientEndedError);
    assert.equal(e.client.id, 2);
    mock.state.clients.set(3, client(3, { state: "starting" }));
    const t = await rove().clients.waitUntilReady(3, { interval: 10, timeout: 50 }).catch((x) => x);
    assert.ok(t instanceof TimeoutError);
  });

  test("stop: one, several, all; stopAll gives [] when none run", async () => {
    for (const id of [1, 2, 3]) mock.state.clients.set(id, client(id));
    assert.deepEqual(await rove().clients.stop(1), [1]);
    assert.equal(mock.last("POST").path, "/api/v1/clients/1/stop");
    assert.deepEqual(await rove().clients.stop([2]), [2]);
    assert.deepEqual(mock.last("POST").body, { clients: [2] });
    assert.deepEqual(await rove().clients.stop("all"), [3]);
    assert.deepEqual(mock.last("POST").body, { clients: "all" });
    const e = await rove().clients.stop("all").catch((x) => x);
    assert.ok(e instanceof ConflictError);
    assert.equal(e.code, "no_clients");
    assert.deepEqual(await rove().clients.stopAll(), []);
    await assert.rejects(rove().clients.stop([]), ValidationError);
    await assert.rejects(rove().clients.stop(Array.from({ length: 51 }, (_, i) => i)), ValidationError);
    await assert.rejects(rove().clients.stop(["1"]), ValidationError);
  });

  test("rejoin and remove", async () => {
    mock.state.clients.set(1, client(1, { sandbox: false, account: { id: "a".repeat(32), user_id: 1, user_name: "m", display_name: "M" }, game: { place_id: 1818, job_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", name: null, private: false } }));
    mock.state.nextId = 2;
    const r = await rove().clients.rejoin(1, { sameServer: false });
    assert.deepEqual(mock.last("POST").body, { same_server: false });
    assert.equal(r.replaces, 1);
    assert.equal(r.clients[0].id, 2);
    await rove().clients.rejoin(1);
    assert.deepEqual(mock.last("POST").body, {});
    await rove().clients.remove(1);
    assert.equal(mock.last("DELETE").path, "/api/v1/clients/1");
    const e = await rove().clients.remove(2).catch((x) => x);
    assert.ok(e instanceof ConflictError);
    assert.equal(e.code, "client_running");
  });

  test("removeEnded removes ended clients only", async () => {
    mock.state.clients.set(1, client(1, { state: "ended", ended_at: 1 }));
    mock.state.clients.set(2, client(2));
    mock.state.clients.set(3, client(3, { state: "rejoining", ended_at: 1, rejoin_at: 2 }));
    assert.deepEqual(await rove().clients.removeEnded(), [1]);
    assert.deepEqual([...mock.state.clients.keys()], [2, 3]);
  });
});

describe("execute and jobs", () => {
  test("waits on the server, then polls /jobs until done", async () => {
    mock.state.clients.set(1, client(1));
    let polls = 0;
    mock.route("POST", "/api/v1/execute", ({ state }) => {
      const j = job("job_aaaaaaaaaaaaaaaa", [1], "running");
      state.jobs.set(j.job, j);
      return { status: 202, body: j };
    });
    mock.route("GET", "/api/v1/jobs/:id", ({ state, params }) => {
      if (++polls === 3) state.jobs.set(params.id, job(params.id, [1], "done"));
      return undefined;
    });
    const j = await rove().execute("task.wait(1) return 42", { clients: [1], timeout: 5000, pollInterval: 10 });
    assert.equal(j.state, "done");
    assert.equal(j.clients[0].values[0].value, "42");
    assert.deepEqual(mock.last("POST", "/api/v1/execute").body, { source: "task.wait(1) return 42", clients: [1], wait: true, timeout: 5 });
    assert.equal(polls, 3);
  });

  test("the server's wait is capped at 60 s; wait:false sends timeout 0", async () => {
    mock.state.clients.set(1, client(1));
    await rove().execute("return 1", { timeout: 120_000 });
    assert.equal(mock.last("POST", "/api/v1/execute").body.timeout, 60);
    await rove().execute("return 1", { wait: false });
    assert.deepEqual(mock.last("POST", "/api/v1/execute").body, { source: "return 1", clients: "all", wait: false, timeout: 0 });
  });

  test("JobTimeoutError carries the job so far", async () => {
    mock.route("POST", "/api/v1/execute", ({ state }) => {
      const j = job("job_bbbbbbbbbbbbbbbb", [1], "running");
      state.jobs.set(j.job, j);
      return { status: 202, body: j };
    });
    const e = await rove().execute("while true do task.wait() end", { clients: 1, timeout: 100, pollInterval: 20 }).catch((x) => x);
    assert.ok(e instanceof JobTimeoutError && e instanceof TimeoutError);
    assert.equal(e.job.job, "job_bbbbbbbbbbbbbbbb");
    assert.equal(e.job.state, "running");
  });

  test("throwOnError: ExecutionError lists the failed runs", async () => {
    mock.route("POST", "/api/v1/execute", () => {
      const j = job("job_cccccccccccccccc", [1, 2]);
      j.clients[1] = { client: 2, status: "error", values: [], error: "script:1: boom", output: [], output_truncated: false };
      return { status: 200, body: j };
    });
    const ok = await rove().execute("x", { clients: [1, 2] });
    assert.equal(ok.clients[1].status, "error");
    const e = await rove().execute("x", { clients: [1, 2], throwOnError: true }).catch((x) => x);
    assert.ok(e instanceof ExecutionError);
    assert.equal(e.failures.length, 1);
    assert.equal(e.failures[0].client, 2);
    assert.match(e.message, /client 2: error \(script:1: boom\)/);
  });

  test("scripts are checked before sending", async () => {
    await assert.rejects(rove().execute(""), /The script is empty/);
    await assert.rejects(rove().execute("   "), /The script is empty/);
    await assert.rejects(rove().execute(42), /Send the Luau/);
    await assert.rejects(rove().execute("x".repeat(1024 * 1024 + 1)), /1 MiB/);
    await assert.rejects(rove().execute("x", { clients: [] }), ValidationError);
    assert.equal(mock.requests.length, 0);
  });

  test("jobs.get and jobs.wait", async () => {
    mock.state.jobs.set("job_dddddddddddddddd", job("job_dddddddddddddddd", [1], "running"));
    const j = await rove().jobs.get("job_dddddddddddddddd");
    assert.equal(j.state, "running");
    setTimeout(() => mock.state.jobs.set("job_dddddddddddddddd", job("job_dddddddddddddddd", [1], "done")), 60);
    const done = await rove().jobs.wait("job_dddddddddddddddd", { pollInterval: 10 });
    assert.equal(done.state, "done");
    const e = await rove().jobs.get("job_nope").catch((x) => x);
    assert.ok(e instanceof NotFoundError);
    assert.equal(e.code, "job_not_found");
  });

  test("a job that vanishes mid-wait is a NotFoundError that says so", async () => {
    mock.route("POST", "/api/v1/execute", () => ({ status: 202, body: job("job_eeeeeeeeeeeeeeee", [1], "running") }));
    const e = await rove().execute("x", { clients: [1], pollInterval: 10 }).catch((x) => x);
    assert.ok(e instanceof NotFoundError);
    assert.match(e.message, /disappeared/);
  });
});

describe("logs", () => {
  const line = (seq, client = 1, text = `line ${seq}`, level = "print") => ({ seq, client, ts: 1766700000000 + seq, level, text });

  test("list, with every query field", async () => {
    mock.state.logs.push(line(1), line(2), line(3));
    const p = await rove().logs.list({ client: 1, after: 1, limit: 1 });
    assert.deepEqual(p, { lines: [line(2)], next: 2, more: true });
    assert.deepEqual(mock.last("GET", "/api/v1/logs").query, { client: "1", after: "1", limit: "1" });
    await assert.rejects(rove().logs.list({ limit: 0 }), /limit is 1 to 1000/);
    await assert.rejects(rove().logs.list({ after: -1 }), /seq/);
  });

  test("search and searchAll page back with before", async () => {
    for (let i = 1; i <= 450; i++) mock.state.logs.push(line(i, 1, i % 2 ? "hit me" : "other"));
    const p = await rove().logs.search("HIT", { client: 1 });
    assert.equal(p.search, true);
    assert.equal(p.more, null);
    assert.equal(p.lines.length, 200);
    assert.equal(p.lines[0].seq, 449);
    const all = [];
    for await (const l of rove().logs.searchAll("hit")) all.push(l.seq);
    assert.equal(all.length, 225);
    assert.equal(new Set(all).size, 225);
    assert.equal(mock.last("GET", "/api/v1/logs").query.before !== undefined, true);
    await assert.rejects(rove().logs.search("x".repeat(501)), /500 characters/);
    // The server counts UTF-8 bytes: 251 "é" are 502.
    await assert.rejects(rove().logs.search("é".repeat(251)), (e) => e instanceof ValidationError && e.field === "query");
    await rove().logs.search("é".repeat(250));
  });

  test("iterate pages with after = next until more is false", async () => {
    for (let i = 1; i <= 25; i++) mock.state.logs.push(line(i, i % 2 ? 1 : 2, `l${i}`, i % 5 === 0 ? "warn" : "print"));
    const seqs = [];
    for await (const l of rove().logs.iterate({ pageSize: 4 })) seqs.push(l.seq);
    assert.deepEqual(seqs, Array.from({ length: 25 }, (_, i) => i + 1));
    const warns = [];
    for await (const l of rove().logs.iterate({ levels: ["warn"], client: 1, pageSize: 3 })) warns.push(l.seq);
    assert.deepEqual(warns, [5, 15, 25]);
  });

  test("latestSeq and follow (tail, then new lines)", async () => {
    for (let i = 1; i <= 12; i++) mock.state.logs.push(line(i));
    assert.equal(await rove().logs.latestSeq(), 12);
    const ac = new AbortController();
    const got = [];
    const done = (async () => {
      for await (const l of rove().logs.follow({ tail: 2, interval: 20, signal: ac.signal })) {
        got.push(l.seq);
        if (got.length === 4) ac.abort();
      }
    })();
    setTimeout(() => mock.state.logs.push(line(13), line(14)), 80);
    await done;
    assert.deepEqual(got, [11, 12, 13, 14]);
  });

  test("follow waits out 5xx and network trouble", async () => {
    mock.state.logs.push(line(1));
    let n = 0;
    mock.route("GET", "/api/v1/logs", () => (++n === 2 ? { status: 503, body: "Service Unavailable" } : undefined));
    const ac = new AbortController();
    const got = [];
    setTimeout(() => mock.state.logs.push(line(2)), 30);
    for await (const l of rove().logs.follow({ after: 0, interval: 10, signal: ac.signal })) {
      got.push(l.seq);
      if (got.length === 2) ac.abort();
    }
    assert.deepEqual(got, [1, 2]);
  });
});

describe("accounts", () => {
  test("list, and name matching like the server", async () => {
    const acc = (id, o) => ({ id, label: "", user_id: 1, user_name: "", display_name: "", alias: "", group: "", favorite: false, status: "valid", ...o });
    mock.state.accounts.push(acc("a".repeat(32), { user_id: 11, user_name: "builder_ana", display_name: "Ana", alias: "Main" }), acc("b".repeat(32), { user_id: 22, user_name: "bob", display_name: "Ana" }));
    const list = await rove().accounts.list();
    assert.equal(list.length, 2);
    assert.equal(matchAccount(list, "main").user_id, 11);
    assert.equal(matchAccount(list, "@BUILDER_ANA").user_id, 11);
    assert.equal(matchAccount(list, 22).user_id, 22);
    assert.equal(matchAccount(list, "b".repeat(32)).user_id, 22);
    assert.throws(() => matchAccount(list, "Ana"), /More than one account/);
    assert.throws(() => matchAccount(list, "nobody"), NotFoundError);
  });
});

describe("webhooks", () => {
  test("create (generated secret), list without secrets, test, remove", async () => {
    const h = await rove().webhooks.create({ url: "https://example.com/hook", events: ["job"], clients: [1, 2] });
    assert.deepEqual(mock.last("POST").body, { url: "https://example.com/hook", events: ["job"], clients: [1, 2] });
    assert.match(h.secret, /^whsec_/);
    const own = await rove().webhooks.create({ url: "https://example.com/two", secret: "s".repeat(16) });
    assert.equal(own.secret, undefined);
    const l = await rove().webhooks.list();
    assert.equal(l.max, 5);
    assert.equal(l.webhooks.length, 2);
    assert.ok(l.webhooks.every((w) => !("secret" in w)));
    const t = await rove().webhooks.test(h.id);
    assert.deepEqual(t, { delivered: true, status: 200, error: null, delivery: "dl_0000000000000001" });
    await rove().webhooks.remove(h.id);
    assert.equal(mock.last("DELETE").path, `/api/v1/webhooks/${h.id}`);
    const e = await rove().webhooks.remove("wh_00000000000").catch((x) => x);
    assert.ok(e instanceof NotFoundError);
    assert.equal(e.code, "webhook_not_found");
  });

  test("a 6th webhook: ConflictError limit_reached", async () => {
    for (let i = 0; i < 5; i++) await rove().webhooks.create({ url: `https://example.com/${i}` });
    const e = await rove().webhooks.create({ url: "https://example.com/6" }).catch((x) => x);
    assert.ok(e instanceof ConflictError);
    assert.equal(e.code, "limit_reached");
  });

  test("checked before spending a webhook token", async () => {
    const bad = [
      [{}, 'Send the address as "url"'],
      [{ url: "not a url" }, "That isn't a web address"],
      [{ url: "https://x.com/" + "a".repeat(2000) }, "too long"],
      [{ url: "https://x.com", events: [] }, "Pick at least one event"],
      [{ url: "https://x.com", events: ["output"] }, "There is no webhook event output"],
      [{ url: "https://x.com", events: "job" }, "events is a list"],
      [{ url: "https://x.com", clients: ["1"] }, "clients is a list of client ids"],
      [{ url: "https://x.com", secret: "short" }, "secret is 16 to 256 characters"],
      [{ url: "https://x.com", secret: "a".repeat(257) }, "secret is 16 to 256 characters"],
      [{ url: "https://x.com", secret: "sixteen chars\nxx" }, "secret is 16 to 256 characters"],
    ];
    for (const [params, text] of bad) {
      const e = await rove().webhooks.create(params).catch((x) => x);
      assert.ok(e instanceof ValidationError, `${JSON.stringify(params)}: ${e}`);
      assert.ok(e.message.includes(text), e.message);
    }
    assert.equal(mock.requests.length, 0);
  });
});

describe("handles", () => {
  test("rove.client(id) acts on that client", async () => {
    mock.state.clients.set(4, client(4));
    const h = rove().client(4);
    assert.equal((await h.get()).id, 4);
    const run = await h.execute("return 1");
    assert.equal(run.client, 4);
    assert.deepEqual(mock.last("POST", "/api/v1/execute").body.clients, [4]);
    assert.deepEqual(await h.eval("return 1"), [42]);
    await h.logs({ after: 3 });
    assert.deepEqual(mock.last("GET", "/api/v1/logs").query, { client: "4", after: "3" });
    assert.deepEqual(await h.stop(), [4]);
    await h.remove();
    assert.throws(() => rove().client(-2), ValidationError);
  });

  test("eval throws ExecutionError on a Luau error", async () => {
    mock.route("POST", "/api/v1/execute", () => {
      const j = job("job_ffffffffffffffff", [1]);
      j.clients[0] = { client: 1, status: "error", values: [], error: "script:2: attempt to index nil with 'x'", output: [], output_truncated: false };
      return { status: 200, body: j };
    });
    const e = await rove().client(1).eval("local t = nil\nreturn t.x").catch((x) => x);
    assert.ok(e instanceof ExecutionError);
    assert.equal(e.failures[0].error, "script:2: attempt to index nil with 'x'");
  });

  test("waitFor a state", async () => {
    mock.state.clients.set(1, client(1, { state: "starting" }));
    setTimeout(() => (mock.state.clients.get(1).state = "ended"), 30);
    const c = await rove().client(1).waitFor(["ended", "failed"], { interval: 10 });
    assert.equal(c.state, "ended");
  });
});

describe("MCP", () => {
  test("callTool, listTools, JSON-RPC errors, tool errors", async () => {
    const seen = [];
    mock.route("POST", "/mcp", ({ body, entry }) => {
      seen.push({ body, headers: entry.headers });
      if (body.method === "tools/list") return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { tools: [{ name: "jump", description: "x", inputSchema: {} }] } } };
      if (body.params?.name === "nope") return { status: 200, body: { jsonrpc: "2.0", id: body.id, error: { code: -32602, message: "Unknown tool: nope" } } };
      if (body.params?.name === "bad") return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [{ type: "text", text: "No such client" }], structuredContent: { error: "You have no client 9", code: "client_not_found" }, isError: true } } };
      if (body.params?.name === "join_game") {
        const text = 'This key doesn\'t have the "control" scope, which join_game needs. Make a key with it in Settings → API keys on play.rove.wtf.';
        return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [{ type: "text", text }], structuredContent: { error: text }, isError: true } } };
      }
      return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [{ type: "text", text: "ok" }], structuredContent: { message: "ok" }, isError: false } } };
    });
    const r = rove();
    const tools = await r.mcp.listTools();
    assert.equal(tools[0].name, "jump");
    assert.equal(seen[0].headers["mcp-protocol-version"], "2025-06-18");
    assert.equal(seen[0].headers.authorization, `Bearer ${KEY}`);
    const ok = await r.mcp.callTool("rove_status", {});
    assert.equal(ok.structuredContent.message, "ok");
    assert.deepEqual(seen.at(-1).body.params, { name: "rove_status", arguments: {} });
    await assert.rejects(r.mcp.callTool("nope"), (e) => e.name === "McpError" && e.rpcCode === -32602);
    await assert.rejects(r.mcp.callTool("bad"), (e) => e instanceof NotFoundError && e.code === "client_not_found");
    const soft = await r.mcp.callTool("bad", {}, { throwOnError: false });
    assert.equal(soft.isError, true);
    // A tool the key's scopes don't allow says so in words only: the same ForbiddenError as the REST routes.
    await assert.rejects(r.mcp.callTool("join_game", {}), (e) => e instanceof ForbiddenError && e.code === "missing_scope" && e.scope === "control");
    await assert.rejects(r.clients.launchPrivateServer({ link: "https://www.roblox.com/share?code=abc&type=Server" }), (e) => e instanceof ForbiddenError && e.scope === "control");
  });

  test("a rate-limited tool call is retried after retry_after", async () => {
    let n = 0;
    mock.route("POST", "/mcp", ({ body }) => {
      n++;
      if (n === 1) return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [], structuredContent: { error: "Too many launches; wait a little", code: "rate_limited", retry_after: 1 }, isError: true } } };
      return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [], structuredContent: { message: "Launching 1 client. Client id 5. Joining takes 10-60 seconds: call wait_for_client." }, isError: false } } };
    });
    mock.state.clients.set(5, client(5, { sandbox: false, state: "starting" }));
    const r = await rove({ maxRetries: 1 }).clients.launchPrivateServer({ link: "https://www.roblox.com/share?code=abc&type=Server", accounts: ["a".repeat(32)] });
    assert.equal(n, 2);
    assert.equal(r.expected, 1);
    assert.deepEqual(r.clients.map((c) => c.id), [5]);
    assert.match(r.message, /Client id 5/);
  });

  test("launchPrivateServer looks up account names and sends join_game", async () => {
    let args;
    mock.route("POST", "/mcp", ({ body }) => {
      args = body.params;
      return { status: 200, body: { jsonrpc: "2.0", id: body.id, result: { content: [], structuredContent: { message: "Launching 2 clients. Client ids 3, 4. Joining takes 10-60 seconds: call wait_for_client." }, isError: false } } };
    });
    mock.state.accounts.push(
      { id: "c".repeat(32), label: "Main", user_id: 11, user_name: "u1", display_name: "Main", alias: "", group: "", favorite: false, status: "valid" },
      { id: "d".repeat(32), label: "Alt", user_id: 22, user_name: "u2", display_name: "Alt", alias: "", group: "", favorite: false, status: "valid" },
    );
    const r = await rove().clients.launchPrivateServer({ link: " https://www.roblox.com/games/1818?privateServerLinkCode=1 ", accounts: ["main", 22], serverMode: "same", gameName: "Crossroads" });
    assert.deepEqual(args, { name: "join_game", arguments: { private_link: "https://www.roblox.com/games/1818?privateServerLinkCode=1", account_ids: ["c".repeat(32), "d".repeat(32)], server_mode: "same", game_name: "Crossroads" } });
    assert.equal(r.expected, 2);
    await assert.rejects(rove().clients.launchPrivateServer({ link: "" }), ValidationError);
  });
});
