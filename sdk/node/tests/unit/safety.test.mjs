// Things that must not go wrong whatever the caller does: the key never shows
// in console output, bodies the server can't read are refused before sending,
// scripts are measured the way Rove sends them, answers that aren't the API's
// are reported as such, and webhook checks only take raw bodies.
import assert from "node:assert/strict";
import { inspect } from "node:util";
import { after, before, beforeEach, describe, test } from "node:test";
import {
  PayloadTooLargeError,
  Rove,
  RoveError,
  TimeoutError,
  ValidationError,
  WebhookVerificationError,
  signWebhook,
  verifyWebhook,
} from "../../dist/esm/index.js";
import { KEY, client, startMock } from "../helpers/mock.mjs";

let mock;
before(async () => {
  mock = await startMock();
});
after(async () => {
  await mock.close();
});
beforeEach(() => mock.reset());

const rove = (o = {}) => new Rove({ apiKey: KEY, baseUrl: mock.url, maxRetries: 0, ...o });
const secretPart = KEY.slice("rove_0123456789ab_".length);

describe("the API key stays out of console output", () => {
  test("inspect and JSON of the client, its resources, handles and streams", async () => {
    const r = rove();
    const s = r.events.connect({ webSocket: "builtin" });
    const q = r.events.connect({ webSocket: "builtin", auth: "query" });
    await Promise.all([s.ready, q.ready]);
    const shown = [
      inspect(r, { depth: Infinity, showHidden: true }),
      inspect(r.client(3), { depth: Infinity, showHidden: true }),
      inspect(r.events, { depth: Infinity }),
      inspect(s, { depth: Infinity, showHidden: true }),
      inspect(q, { depth: Infinity, showHidden: true }),
      inspect(r.http, { depth: Infinity }),
      JSON.stringify(r.http),
    ];
    for (const text of shown) assert.ok(!text.includes(secretPart), text.slice(0, 200));
    // ...while the requests still carry it.
    await r.status();
    assert.equal(mock.last("GET", "/api/v1/status").headers.authorization, `Bearer ${KEY}`);
    assert.equal(mock.ws.connections[0].req.headers.authorization, `Bearer ${KEY}`);
    await Promise.all([s.close(), q.close()]);
  });
});

describe("bodies the server can't read", () => {
  test("a lone surrogate anywhere in a body is refused before sending, naming the field", async () => {
    mock.state.clients.set(1, client(1));
    const half = "🌍".slice(0, 1);
    const e = await rove().execute(`return "${half}"`, { clients: [1] }).catch((x) => x);
    assert.ok(e instanceof ValidationError, String(e));
    assert.equal(e.field, "source");
    const e2 = await rove().clients.launch({ placeId: 1818, accounts: ["ok", `bad${half}`] }).catch((x) => x);
    assert.ok(e2 instanceof ValidationError);
    assert.equal(e2.field, "accounts[1]");
    assert.equal(mock.requests.length, 0);
    // Whole emoji and other text are fine.
    await rove().execute('return "🌍 é \\0"', { clients: [1] });
    assert.equal(mock.last("POST", "/api/v1/execute").body.source, 'return "🌍 é \\0"');
  });
});

describe("scripts are measured as Rove sends them", () => {
  test("over 1 MiB once escaped and framed: PayloadTooLargeError, nothing sent", async () => {
    mock.state.clients.set(1, client(1));
    // 600 KiB of backslashes is 1.2 MiB in the Luau string Rove sends.
    const escaped = "return '" + "\\\\".repeat(300 * 1024) + "'";
    const e = await rove().execute(escaped, { clients: [1] }).catch((x) => x);
    assert.ok(e instanceof PayloadTooLargeError, String(e));
    assert.equal(e.code, "too_large");
    assert.equal(e.status, undefined);
    assert.match(e.message, /1 MiB as Rove sends them/);
    // Over 1 MiB as it is.
    const big = await rove().execute("x".repeat(1024 * 1024 + 1), { clients: [1] }).catch((x) => x);
    assert.ok(big instanceof PayloadTooLargeError);
    assert.equal(mock.requests.length, 0);
    // Just under: sent.
    await rove().execute("--" + "x".repeat(1024 * 1024 - 4000), { clients: [1] });
    assert.ok(mock.last("POST", "/api/v1/execute"));
  });
});

describe("answers that aren't the API's", () => {
  test("a 200 that isn't JSON (a web page at a wrong base URL) is an error, not data", async () => {
    mock.route("GET", "/api/v1/status", () => ({ status: 200, body: "<!doctype html><title>app</title>" }));
    const e = await rove().status().catch((x) => x);
    assert.ok(e instanceof RoveError);
    assert.equal(e.code, "invalid_response");
    assert.equal(e.status, 200);
    assert.match(e.message, /isn't JSON/);
  });

  test("an empty 204 is still fine", async () => {
    mock.state.clients.set(2, client(2, { ended_at: 5, state: "ended" }));
    await rove().clients.remove(2);
  });
});

describe("webhook bodies must be raw", () => {
  test("parsed JSON instead of the raw body: WebhookVerificationError invalid_body", () => {
    const secret = "whsec_" + "a".repeat(48);
    const raw = JSON.stringify({ id: "dl_0000000000000001", type: "ping", created: 1, data: { webhook: "wh_00000000000" } });
    const headers = signWebhook(secret, raw);
    for (const body of [JSON.parse(raw), null, 42]) {
      assert.throws(() => verifyWebhook({ body, headers, secret }), (e) => e instanceof WebhookVerificationError && e.code === "invalid_body");
    }
    // Any byte view works.
    const view = new DataView(new TextEncoder().encode(raw).buffer);
    assert.equal(verifyWebhook({ body: view, headers, secret }).type, "ping");
  });

  test("webhook secrets are measured in UTF-8 bytes, like the server", async () => {
    await rove().webhooks.create({ url: "https://example.com/a", secret: "é".repeat(8) }); // 8 characters, 16 bytes: fine
    assert.equal(mock.last("POST", "/api/v1/webhooks").body.secret, "é".repeat(8));
    mock.requests.length = 0;
    const e = await rove().webhooks.create({ url: "https://example.com/b", secret: "é".repeat(129) }).catch((x) => x); // 258 bytes
    assert.ok(e instanceof ValidationError);
    assert.equal(e.field, "secret");
    assert.equal(mock.requests.length, 0);
  });
});

describe("a mangled API key is refused without being quoted", () => {
  test("line breaks, spaces and non-ASCII characters: invalid_api_key, and the message holds no part of the key", () => {
    const secret = "S3cr3tPartThatMustNeverShow0123456789abcdef";
    for (const bad of [`rove_0123456789ab_${secret.slice(0, 20)}\n${secret.slice(20)}`, `rove_0123456789ab_${secret} x`, `rove_0123456789ab_${secret}​`, `rove_0123456789ab_“${secret}”`]) {
      const e = (() => {
        try {
          new Rove({ apiKey: bad, baseUrl: "http://127.0.0.1:9" });
        } catch (x) {
          return x;
        }
      })();
      assert.ok(e instanceof RoveError, String(e));
      assert.equal(e.code, "invalid_api_key");
      const shown = inspect(e, { depth: Infinity, showHidden: true }) + JSON.stringify(e);
      assert.ok(!shown.includes(secret.slice(0, 12)) && !shown.includes(secret.slice(-12)), shown);
    }
    // Surrounding whitespace (a newline from a file) is trimmed, not refused.
    assert.equal(new Rove({ apiKey: ` ${KEY}\n`, baseUrl: "http://127.0.0.1:9" }).http.apiKey(), KEY);
  });
});

describe("timers past what setTimeout takes", () => {
  test("timeout: Infinity or 30 days means no timeout, not one that fires after 1 ms", async () => {
    mock.route("GET", "/api/v1/status", async () => {
      await new Promise((r) => setTimeout(r, 60));
      return { status: 200, body: { key: {}, user: {}, session: { linked: true, active: true }, server: {} } };
    });
    const warnings = [];
    const onWarning = (w) => warnings.push(w.name);
    process.on("warning", onWarning);
    try {
      for (const timeout of [Infinity, 30 * 86_400_000, 0]) {
        const s = await rove({ timeout }).status();
        assert.equal(s.session.active, true, `timeout ${timeout}`);
      }
      await new Promise((r) => setImmediate(r));
      assert.ok(!warnings.includes("TimeoutOverflowWarning"), warnings.join(","));
    } finally {
      process.off("warning", onWarning);
    }
  });

  test("keepAlive 0 or Infinity sends no pings (instead of one every millisecond); stream.waitFor times out with TimeoutError", async () => {
    for (const keepAlive of [0, Infinity]) {
      const s = rove().events.connect({ webSocket: "builtin", keepAlive, pongTimeout: Infinity, connectTimeout: Infinity });
      await s.ready;
      await new Promise((r) => setTimeout(r, 150));
      const conn = mock.ws.connections.at(-1);
      assert.equal(conn.received.length, 0, `keepAlive ${keepAlive}: sent ${conn.received.length} messages`);
      const e = await s.waitFor(() => false, { timeout: 30 }).catch((x) => x);
      assert.ok(e instanceof TimeoutError && e.code === "timeout", String(e));
      await s.close();
    }
  });
});
