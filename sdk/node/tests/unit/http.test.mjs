// The request core: headers, error mapping, retries, timeouts, aborts.
import assert from "node:assert/strict";
import { createServer } from "node:net";
import { after, before, beforeEach, describe, test } from "node:test";
import {
  AuthenticationError,
  BadRequestError,
  ConflictError,
  ConnectionError,
  ForbiddenError,
  NotFoundError,
  NotLinkedError,
  PayloadTooLargeError,
  RateLimitError,
  RejectedError,
  Rove,
  RoveError,
  ServerError,
  SessionEndedError,
  TimeoutError,
  VERSION,
} from "../../dist/esm/index.js";
import { KEY, startMock } from "../helpers/mock.mjs";

let mock;
before(async () => {
  mock = await startMock();
});
after(async () => {
  await mock.close();
});
beforeEach(() => mock.reset());

const rove = (o = {}) => new Rove({ apiKey: KEY, baseUrl: mock.url, maxRetries: 2, ...o });

describe("configuration", () => {
  test("needs a key; reads ROVE_API_KEY then ROVE_KEY, and ROVE_API_URL then ROVE_BASE_URL", () => {
    const saved = { a: process.env.ROVE_API_KEY, b: process.env.ROVE_KEY, u: process.env.ROVE_API_URL, v: process.env.ROVE_BASE_URL };
    try {
      delete process.env.ROVE_API_KEY;
      delete process.env.ROVE_KEY;
      delete process.env.ROVE_BASE_URL;
      assert.throws(() => new Rove(), (e) => e instanceof RoveError && e.code === "missing_api_key");
      process.env.ROVE_KEY = "rove_fromkey";
      assert.equal(new Rove().http.apiKey(), "rove_fromkey");
      process.env.ROVE_API_KEY = " rove_fromapikey\n";
      assert.equal(new Rove().http.apiKey(), "rove_fromapikey");
      process.env.ROVE_BASE_URL = "https://second.test";
      assert.equal(new Rove().baseUrl, "https://second.test/api/v1");
      process.env.ROVE_API_URL = "https://example.test";
      assert.equal(new Rove().baseUrl, "https://example.test/api/v1");
      delete process.env.ROVE_API_URL;
      delete process.env.ROVE_BASE_URL;
      assert.equal(new Rove().baseUrl, "https://api.rove.wtf/api/v1");
    } finally {
      for (const [k, v] of [["ROVE_API_KEY", saved.a], ["ROVE_KEY", saved.b], ["ROVE_API_URL", saved.u], ["ROVE_BASE_URL", saved.v]]) {
        if (v === undefined) delete process.env[k];
        else process.env[k] = v;
      }
    }
  });

  test("base URLs are normalised", () => {
    assert.equal(rove({ baseUrl: "http://127.0.0.1:9/api/v1/" }).baseUrl, "http://127.0.0.1:9/api/v1");
    assert.equal(rove({ baseUrl: "https://api.rove.wtf" }).baseUrl, "https://api.rove.wtf/api/v1");
    assert.throws(() => rove({ baseUrl: "ftp://x" }), RoveError);
    assert.throws(() => rove({ baseUrl: "not a url" }), RoveError);
  });

  test("sends the key, a rove-sdk-node User-Agent, JSON bodies", async () => {
    const r = rove({ userAgent: "my-bot/2" });
    await r.status();
    const req = mock.last("GET", "/api/v1/status");
    assert.equal(req.headers.authorization, `Bearer ${KEY}`);
    assert.match(req.headers["user-agent"], new RegExp(`^rove-sdk-node/${VERSION.replace(/\./g, "\\.")} \\(node/[0-9.]+; [a-z0-9]+\\) my-bot/2$`));
    assert.equal(req.headers.accept, "application/json");
    assert.equal(req.headers["content-type"], undefined);
    await r.execute("return 1", { clients: "all" }).catch(() => {});
    assert.equal(mock.last("POST", "/api/v1/execute").headers["content-type"], "application/json");
  });

  test("index() needs no key", async () => {
    const idx = await rove().index();
    assert.deepEqual(idx, { name: "Rove API", version: 1, docs: "https://docs.rove.wtf/rove-api" });
    assert.equal(mock.last("GET", "/api/v1").headers.authorization, undefined);
  });
});

describe("error mapping", () => {
  const cases = [
    [400, "bad_request", BadRequestError],
    [401, "unauthorized", AuthenticationError],
    [403, "missing_scope", ForbiddenError],
    [404, "client_not_found", NotFoundError],
    [409, "no_clients", ConflictError],
    [409, "not_linked", NotLinkedError],
    [409, "session_ended", SessionEndedError],
    [413, "too_large", PayloadTooLargeError],
    [422, "rejected", RejectedError],
    [500, "internal", ServerError],
    [501, "not_available", ServerError],
  ];
  for (const [status, code, Cls] of cases) {
    test(`${status} ${code} -> ${Cls.name}`, async () => {
      mock.route("GET", "/api/v1/status", () => ({ status, body: { error: { code, message: `msg ${code}` } } }));
      const e = await rove({ maxRetries: 0 }).status().catch((x) => x);
      assert.ok(e instanceof Cls, e?.constructor?.name);
      assert.ok(e instanceof RoveError);
      assert.equal(e.status, status);
      assert.equal(e.code, code);
      assert.equal(e.message, `msg ${code}`);
      assert.equal(e.method, "GET");
      assert.equal(e.url, `${mock.url}/status`);
      assert.deepEqual(e.body, { error: { code, message: `msg ${code}` } });
    });
  }

  test("session_ended and not_linked are both ConflictErrors", async () => {
    mock.route("GET", "/api/v1/clients", () => ({ status: 409, body: { error: { code: "session_ended", message: "ended" } } }));
    const e = await rove().clients.list().catch((x) => x);
    assert.ok(e instanceof SessionEndedError && e instanceof ConflictError);
    assert.equal(mock.requests.filter((r) => r.path === "/api/v1/clients").length, 1, "a 409 is never retried");
  });

  test("403 names the missing scope", async () => {
    mock.route("GET", "/api/v1/accounts", () => ({ status: 403, body: { error: { code: "missing_scope", message: 'This key doesn\'t have the "accounts" scope. Make a key with it in Settings → API keys on play.rove.wtf.' } } }));
    const e = await rove().accounts.list().catch((x) => x);
    assert.ok(e instanceof ForbiddenError);
    assert.equal(e.scope, "accounts");
  });

  test("non-JSON errors: 405 empty, 413 text/plain, trailing-slash 404", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 405, body: undefined, headers: { allow: "POST" } }));
    let e = await rove().status().catch((x) => x);
    assert.ok(e instanceof RoveError);
    assert.equal(e.status, 405);
    assert.equal(e.code, "method_not_allowed");
    assert.match(e.message, /405/);
    mock.route("GET", "/api/v1/status", () => ({ status: 413, body: "length limit exceeded" }));
    e = await rove().status().catch((x) => x);
    assert.ok(e instanceof PayloadTooLargeError);
    assert.equal(e.code, "too_large");
    assert.match(e.message, /length limit exceeded/);
    mock.route("GET", "/api/v1/status", () => ({ status: 404, body: undefined }));
    e = await rove().status().catch((x) => x);
    assert.ok(e instanceof NotFoundError);
    assert.equal(e.code, "not_found");
  });

  test("x-request-id is kept when a server sends one", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 400, body: { error: { code: "bad_request", message: "x" } }, headers: { "x-request-id": "req_1" } }));
    const e = await rove().status().catch((x) => x);
    assert.equal(e.requestId, "req_1");
  });
});

describe("retries", () => {
  test("429: waits Retry-After, then succeeds (also for POST)", async () => {
    mock.route("POST", "/api/v1/clients", ({ count }) =>
      count === 1 ? { status: 429, body: { error: { code: "rate_limited", message: "Too many launches; wait a little", retry_after: 1 } }, headers: { "retry-after": "1" } } : undefined,
    );
    const t0 = Date.now();
    const r = await rove().clients.launch({ sandbox: true });
    assert.ok(Date.now() - t0 >= 950, "waited about a second");
    assert.equal(r.expected, 1);
    assert.equal(mock.requests.filter((x) => x.method === "POST" && x.path === "/api/v1/clients").length, 2);
  });

  test("429 past maxRetries throws RateLimitError with retryAfter", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 429, body: { error: { code: "rate_limited", message: "This key is making requests too fast", retry_after: 1 } }, headers: { "retry-after": "1" } }));
    const e = await rove({ maxRetries: 1 }).status().catch((x) => x);
    assert.ok(e instanceof RateLimitError);
    assert.equal(e.retryAfter, 1);
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/status").length, 2);
  });

  test("a Retry-After longer than maxRetryDelay throws at once (the 5-minute lockout)", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 429, body: { error: { code: "rate_limited", message: "Too many requests with a wrong or revoked key", retry_after: 300 } }, headers: { "retry-after": "300" } }));
    const t0 = Date.now();
    const e = await rove().status().catch((x) => x);
    assert.ok(e instanceof RateLimitError);
    assert.equal(e.retryAfter, 300);
    assert.ok(Date.now() - t0 < 1000);
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/status").length, 1);
  });

  test("5xx: GET is retried, POST /execute isn't (it may have run)", async () => {
    mock.route("GET", "/api/v1/clients", ({ count }) => (count < 3 ? { status: 502, body: "Bad Gateway" } : undefined));
    assert.deepEqual(await rove().clients.list(), []);
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/clients").length, 3);
    mock.route("POST", "/api/v1/execute", () => ({ status: 502, body: "Bad Gateway" }));
    const e = await rove().execute("return 1").catch((x) => x);
    assert.ok(e instanceof ServerError);
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/execute").length, 1);
  });

  test("503 disabled is retried even for POST (nothing ran)", async () => {
    mock.route("POST", "/api/v1/execute", ({ count }) => (count === 1 ? { status: 503, body: { error: { code: "disabled", message: "Rove's API is switched off right now" } } } : undefined));
    mock.state.clients.set(1, { id: 1, ended_at: null });
    const j = await rove().execute("return 1");
    assert.equal(j.state, "done");
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/execute").length, 2);
  });

  test("501 not_available is not retried", async () => {
    mock.route("GET", "/api/v1/logs", () => ({ status: 501, body: { error: { code: "not_available", message: "Log search isn't available on this server yet" } } }));
    const e = await rove().logs.search("x").catch((x) => x);
    assert.ok(e instanceof ServerError);
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/logs").length, 1);
  });

  test("a reset connection: GET retried, POST /clients not", async () => {
    mock.route("GET", "/api/v1/status", ({ count, res }) => {
      if (count === 1) {
        res.socket.destroy();
        return null;
      }
      return { status: 200, body: { ok: true } };
    });
    assert.deepEqual(await rove().status(), { ok: true });
    mock.route("POST", "/api/v1/clients", ({ res }) => {
      res.socket.destroy();
      return null;
    });
    const e = await rove().clients.launch({ sandbox: true }).catch((x) => x);
    assert.ok(e instanceof ConnectionError, e?.constructor?.name);
    assert.equal(mock.requests.filter((x) => x.method === "POST" && x.path === "/api/v1/clients").length, 1);
  });

  test("a refused connection is retried for any method (it never reached a server), then ConnectionError", async () => {
    const port = await new Promise((resolve) => {
      const s = createServer();
      s.listen(0, "127.0.0.1", () => {
        const p = s.address().port;
        s.close(() => resolve(p));
      });
    });
    let calls = 0;
    const counting = (input, init) => {
      calls++;
      return fetch(input, init);
    };
    const r = new Rove({ apiKey: KEY, baseUrl: `http://127.0.0.1:${port}/api/v1`, maxRetries: 2, fetch: counting });
    const e = await r.clients.launch({ sandbox: true }).catch((x) => x);
    assert.ok(e instanceof ConnectionError);
    assert.equal(e.code, "connection_error");
    assert.equal(calls, 3);
  });

  test("timeouts: TimeoutError; retried for GET", async () => {
    mock.route("GET", "/api/v1/status", async ({ count }) => {
      if (count === 1) await new Promise((r) => setTimeout(r, 400));
      return { status: 200, body: { fine: count } };
    });
    assert.deepEqual(await rove({ timeout: 150 }).status(), { fine: 2 });
    mock.route("POST", "/api/v1/clients", async () => {
      await new Promise((r) => setTimeout(r, 400));
      return { status: 202, body: {} };
    });
    const e = await rove({ timeout: 150 }).clients.launch({ sandbox: true }).catch((x) => x);
    assert.ok(e instanceof TimeoutError);
    assert.equal(e.code, "timeout");
  });

  test("DELETE retried after a reset answers 404: counted as done", async () => {
    mock.state.clients.set(7, { id: 7, ended_at: 1, rejoin_at: null });
    mock.route("DELETE", "/api/v1/clients/:id", ({ count, res, state }) => {
      if (count === 1) {
        state.clients.delete(7); // it worked, but the answer got lost
        res.socket.destroy();
        return null;
      }
      return undefined;
    });
    await rove().clients.remove(7);
    assert.equal(mock.requests.filter((x) => x.method === "DELETE").length, 2);
  });

  test("an abort signal cancels a request and a retry wait", async () => {
    mock.route("GET", "/api/v1/status", async () => {
      await new Promise((r) => setTimeout(r, 500));
      return { status: 200, body: {} };
    });
    const ac = new AbortController();
    setTimeout(() => ac.abort(new Error("stop it")), 50);
    const e = await rove().status({ signal: ac.signal }).catch((x) => x);
    assert.equal(e.message, "stop it");
    mock.route("GET", "/api/v1/clients", () => ({ status: 429, body: { error: { code: "rate_limited", message: "x", retry_after: 5 } }, headers: { "retry-after": "5" } }));
    const ac2 = new AbortController();
    setTimeout(() => ac2.abort(), 100);
    const t0 = Date.now();
    const e2 = await rove().clients.list({ signal: ac2.signal }).catch((x) => x);
    assert.equal(e2.name, "AbortError");
    assert.ok(Date.now() - t0 < 2000);
  });

  test("maxRetries per call", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 500, body: { error: { code: "internal", message: "x" } } }));
    await rove({ maxRetries: 5 }).status({ maxRetries: 0 }).catch(() => {});
    assert.equal(mock.requests.filter((x) => x.path === "/api/v1/status").length, 1);
  });
});
