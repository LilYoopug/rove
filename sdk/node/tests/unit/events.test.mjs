// The event stream, over this SDK's own WebSocket client and (where the
// runtime has one) the global WebSocket: events, keepalive, framing,
// reconnects, refusals, resume, close.
import assert from "node:assert/strict";
import { after, afterEach, before, beforeEach, describe, test } from "node:test";
import {
  AuthenticationError,
  BadRequestError,
  ConnectionError,
  EventStream,
  ForbiddenError,
  NotLinkedError,
  Rove,
  RoveError,
} from "../../dist/esm/index.js";
import { KEY, client, roveGreeting, startMock } from "../helpers/mock.mjs";

let mock;
before(async () => {
  mock = await startMock();
});
after(async () => {
  await mock.close();
});
beforeEach(() => mock.reset());
// Close every stream a test opened, so a failing test can't leave one reconnecting.
const streams = [];
const track = (s) => (streams.push(s), s);
afterEach(async () => {
  await Promise.all(streams.splice(0).map((s) => s.close()));
});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const rove = (apiKey = KEY) => {
  const r = new Rove({ apiKey, baseUrl: mock.url, maxRetries: 0 });
  const connect = r.events.connect.bind(r.events);
  r.events.connect = (o) => track(connect(o));
  return r;
};
const fast = { initialDelay: 10, maxDelay: 50 };
async function until(pred, ms = 3000) {
  const end = Date.now() + ms;
  while (!pred()) {
    if (Date.now() > end) throw new Error("timed out waiting");
    await sleep(5);
  }
}

const transports = ["builtin"];
if (typeof globalThis.WebSocket === "function") transports.push("global", "auto");

for (const transport of transports) {
  describe(`event stream (${transport})`, () => {
    const open = (o = {}) => rove().events.connect({ webSocket: transport, reconnect: fast, ...o });
    // A WHATWG WebSocket can't read a refusal, so each of its failed tries is
    // followed by one with the builtin client: two handshakes per attempt.
    const attempt = (n) => (transport === "builtin" ? n : Math.ceil(n / 2));

    test("hello, session, clients; typed listeners and `event`", async () => {
      mock.state.clients.set(1, client(1));
      const s = open();
      const types = [];
      const clientsSeen = [];
      s.on("event", (e) => types.push(e.type));
      s.on("clients", (e) => clientsSeen.push(e.clients.map((c) => c.id)));
      const hello = await s.ready;
      assert.equal(hello.type, "hello");
      assert.equal(typeof hello.at, "number");
      assert.ok(types.includes("clients"), "ready waits for the snapshot");
      assert.deepEqual(types.slice(0, 3), ["hello", "session", "clients"]);
      assert.deepEqual(clientsSeen, [[1]]);
      assert.deepEqual(s.clients.map((c) => c.id), [1]);
      assert.equal(s.state, "open");
      const conn = mock.ws.connections[0];
      assert.equal(conn.req.headers.authorization, `Bearer ${KEY}`);
      assert.match(conn.req.headers["user-agent"], /^rove-sdk-node\//);
      conn.json({ type: "client", change: "added", client: client(2) });
      conn.json({ type: "job", job: { job: "job_1", state: "done", created: 1, finished: 2, clients: [] } });
      const got = await s.waitFor((e) => e.type === "job", { timeout: 2000 });
      assert.equal(got.job.job, "job_1");
      assert.deepEqual(s.clients.map((c) => c.id), [1, 2]);
      await s.close();
    });

    test("ready resolves without a snapshot when the session isn't attached, or kinds have no client", async () => {
      mock.ws.onConnection = (conn) => {
        conn.json({ type: "hello", key: {}, kinds: ["client"], clients: null });
        conn.json({ type: "session", state: "ended" });
      };
      const s = open();
      await s.ready;
      assert.equal(s.clients.length, 0);
      mock.ws.onConnection = null;
      const t = open({ kinds: ["job"] });
      await t.ready;
    });

    test("kinds and clients go in the query", async () => {
      const s = open({ kinds: ["client", "job"], clients: [3, 4] });
      const hello = await s.ready;
      assert.deepEqual(hello.kinds, ["client", "job"]);
      assert.deepEqual(mock.ws.connections[0].url.searchParams.get("clients"), "3,4");
      await s.close();
      assert.throws(() => open({ kinds: ["output", "nope"] }), BadRequestError);
    });

    test("async iteration, filtered by type", async () => {
      const s = open();
      await s.ready;
      const conn = mock.ws.connections[0];
      const it = s.iterate("output", "batch");
      conn.json({ type: "batch", batch: { id: "b", total: 1, launched: 0, failed: 0, done: false, cancelled: false, current: "", note: "" } });
      conn.json({ type: "pong" });
      conn.json({ type: "output", client: 1, lines: [{ seq: 5, ts: 1, level: "print", text: "hi" }] });
      const a = await it.next();
      const b = await it.next();
      assert.equal(a.value.type, "batch");
      assert.equal(b.value.type, "output");
      assert.equal(b.value.lines[0].text, "hi");
      await it.return();
      await s.close();
      const after = [];
      for await (const e of s) after.push(e);
      assert.deepEqual(after, [], "a closed stream's iterator ends at once");
    });

    test("keepalive pings get pongs; a silent server is dropped and reconnected", async () => {
      const s = open({ keepAlive: 40, pongTimeout: 60 });
      await s.ready;
      await until(() => mock.ws.connections[0].received.includes('{"type":"ping"}'));
      await sleep(150);
      assert.equal(mock.ws.handshakes, 1, "pongs keep it up");
      mock.ws.onConnection = (conn, u) => {
        roveGreeting(conn, u, mock.state);
        conn.onText = null;
      };
      mock.ws.connections[0].destroy();
      await until(() => mock.ws.handshakes === 2);
      // this one never answers pings
      await until(() => mock.ws.handshakes >= 3, 3000);
      await s.close();
    });

    test("the server's WebSocket pings are answered", async () => {
      const s = open();
      await s.ready;
      const conn = mock.ws.connections[0];
      conn.ping(Buffer.from("x"));
      await until(() => conn.pongs === 1);
      await s.close();
    });

    test("client frames are masked; fragmented and large messages arrive whole", async () => {
      const s = open();
      await s.ready;
      const conn = mock.ws.connections[0];
      s.ping();
      await until(() => conn.received.length > 0);
      assert.equal(conn.unmaskedSeen, false);
      const big = "x".repeat(200_000);
      conn.json({ type: "output", client: 1, lines: [{ seq: 1, ts: 1, level: "print", text: big }] }, { fragments: 5 });
      const e = await s.waitFor((x) => x.type === "output", { timeout: 3000 });
      assert.equal(e.lines[0].text.length, 200_000);
      conn.text("not json at all");
      conn.json({ type: "pong" });
      await s.waitFor((x) => x.type === "pong", { timeout: 2000 });
      await s.close();
    });

    test("close(): a clean close, no reconnect, `close` event", async () => {
      const s = open();
      await s.ready;
      const conn = mock.ws.connections[0];
      let closes = 0;
      s.on("close", () => closes++);
      const info = await s.close();
      assert.equal(s.state, "closed");
      assert.equal(info.error, undefined);
      await until(() => conn.closed !== null);
      assert.equal(conn.closed.code, 1000);
      await sleep(80);
      assert.equal(mock.ws.handshakes, 1);
      assert.equal(closes, 1);
    });

    test("the server closing without a code (1005): reconnect, `disconnect` + `reconnecting`", async () => {
      const s = open();
      await s.ready;
      const seen = [];
      s.on("disconnect", (d) => seen.push(["disconnect", d.code, d.willReconnect]));
      s.on("reconnecting", (r) => seen.push(["reconnecting", r.attempt]));
      s.on("open", (o) => seen.push(["open", o.reconnected]));
      mock.ws.connections[0].close();
      await until(() => mock.ws.handshakes === 2 && seen.some((x) => x[0] === "open"));
      assert.deepEqual(seen[0], ["disconnect", 1005, true]);
      assert.deepEqual(seen[1], ["reconnecting", 1]);
      assert.deepEqual(seen[2], ["open", true]);
      await s.close();
    });

    test("an abrupt drop (1006) reconnects too", async () => {
      const s = open();
      await s.ready;
      const codes = [];
      s.on("disconnect", (d) => codes.push(d.code));
      mock.ws.connections[0].destroy();
      await until(() => mock.ws.handshakes === 2);
      assert.deepEqual(codes, [1006]);
      await s.close();
    });

    test("401 on the handshake: fatal AuthenticationError (ready rejects, iterator throws)", async () => {
      const s = rove("rove_wrong_key").events.connect({ webSocket: transport, reconnect: fast });
      await assert.rejects(s.ready, AuthenticationError);
      const info = await s.closed;
      assert.ok(info.error instanceof AuthenticationError);
      assert.equal(info.error.status, 401);
      assert.equal(info.error.code, "unauthorized");
      await assert.rejects(async () => {
        for await (const _ of s) {
          // nothing
        }
      }, AuthenticationError);
    });

    test("403 and 400 refusals are fatal", async () => {
      mock.ws.refuse = () => ({ status: 403, body: { error: { code: "missing_scope", message: 'The event stream needs a key with the "read" scope' } } });
      let s = open();
      let info = await s.closed;
      assert.ok(info.error instanceof ForbiddenError);
      assert.equal(info.error.scope, "read");
      mock.ws.refuse = () => ({ status: 400, body: { error: { code: "bad_request", message: "clients is a comma-separated list of client ids" } } });
      s = open();
      info = await s.closed;
      assert.ok(info.error instanceof BadRequestError);
    });

    test("a 404 or a 200 page instead of an upgrade is fatal (a wrong base URL), not retried forever", async () => {
      for (const [status, body] of [[404, { error: { code: "not_found", message: "There's no such API endpoint." } }], [200, "<!doctype html>"], [405, ""]]) {
        mock.ws.refuse = () => ({ status, body });
        const s = open();
        const err = await s.ready.then(() => null, (e) => e);
        assert.ok(err instanceof RoveError, `${status}: ${err}`);
        assert.equal(err.status, status);
        const info = await s.closed;
        assert.equal(info.error, err);
        assert.ok(mock.ws.handshakes <= attempt(1) * 2, `${status}: ${mock.ws.handshakes} handshakes`);
        mock.ws.handshakes = 0;
      }
    });

    test("409 not_linked: keeps trying (or ends when whenNotLinked is false)", async () => {
      mock.ws.refuse = (req, u, n) => (attempt(n) <= 2 ? { status: 409, body: { error: { code: "not_linked", message: "not linked" } } } : null);
      const tries = [];
      const s = rove().events.connect({ webSocket: transport, reconnect: { ...fast, maxDelay: 30 } });
      s.on("reconnecting", (r) => tries.push(r.error?.code));
      // not_linked waits at least min(maxDelay, 5 s) between tries: 30 ms here
      await s.ready;
      assert.deepEqual(tries, ["not_linked", "not_linked"]);
      await s.close();
      mock.ws.refuse = () => ({ status: 409, body: { error: { code: "not_linked", message: "not linked" } } });
      const t = rove().events.connect({ webSocket: transport, reconnect: { ...fast, whenNotLinked: false } });
      const info = await t.closed;
      assert.ok(info.error instanceof NotLinkedError);
    });

    test("429 with Retry-After is waited out", async () => {
      mock.ws.refuse = (req, u, n) => (attempt(n) === 1 ? { status: 429, body: { error: { code: "rate_limited", message: "At most 3 event sockets at once", retry_after: 1 } }, headers: { "retry-after": "1" } } : null);
      const delays = [];
      const s = open();
      s.on("reconnecting", (r) => delays.push([r.delay, r.error?.retryAfter]));
      const t0 = Date.now();
      await s.ready;
      assert.ok(Date.now() - t0 >= 950);
      assert.ok(delays[0][0] >= 1000);
      assert.equal(delays[0][1], 1);
      await s.close();
    });

    test("maxAttempts: gives up with the last error", async () => {
      mock.ws.refuse = () => ({ status: 503, body: { error: { code: "disabled", message: "Rove's API is switched off right now" } } });
      const s = rove().events.connect({ webSocket: transport, reconnect: { ...fast, maxAttempts: 2 } });
      const info = await s.closed;
      assert.equal(info.error.code, "disabled");
      assert.equal(info.error.status, 503);
      assert.equal(mock.ws.handshakes, transport === "builtin" ? 3 : 6, "each global attempt is followed by a builtin one that reads the refusal");
    });

    test("closing: revoked ends the stream with AuthenticationError, no reconnect", async () => {
      const s = open();
      await s.ready;
      const conn = mock.ws.connections[0];
      conn.json({ type: "closing", reason: "revoked" });
      conn.close();
      const info = await s.closed;
      assert.ok(info.error instanceof AuthenticationError);
      assert.equal(info.error.code, "revoked");
      await sleep(60);
      assert.equal(mock.ws.handshakes, 1);
    });

    test("no reconnect when reconnect is false", async () => {
      const s = rove().events.connect({ webSocket: transport, reconnect: false });
      await s.ready;
      mock.ws.connections[0].close();
      const info = await s.closed;
      assert.equal(info.code, 1005);
      assert.equal(info.error, undefined);
      assert.equal(mock.ws.handshakes, 1);
    });

    test("auth: query puts the key in the URL instead", async () => {
      const s = open({ auth: "query" });
      await s.ready;
      const conn = mock.ws.connections[0];
      assert.equal(conn.url.searchParams.get("token"), KEY);
      assert.equal(conn.req.headers.authorization, undefined);
      await s.close();
    });

    test("resume: missed client changes and output come back, marked replayed", async () => {
      mock.state.clients.set(1, client(1));
      mock.state.clients.set(2, client(2));
      const s = open();
      const events = [];
      s.on("event", (e) => events.push(e));
      await s.ready;
      await until(() => events.some((e) => e.type === "clients"));
      const c1 = mock.ws.connections[0];
      const base = Date.now() + 60_000; // printed after the stream started
      const line = (seq, text, level = "print", extra = {}) => ({ seq, ts: base + seq, level, text, ...extra });
      c1.json({ type: "output", client: 1, lines: [line(10, "a"), line(11, "b"), line(12, "c")] });
      await until(() => events.some((e) => e.type === "output"));
      // While the socket is down: 2 ends, 3 starts, client 1 prints 13-15 (14 is an input line).
      mock.state.clients.get(2).state = "ended";
      mock.state.clients.get(2).ended_at = 5;
      mock.state.clients.set(3, client(3));
      mock.state.logs.push({ client: 1, ...line(11, "b") }, { client: 1, ...line(12, "c") }, { client: 1, ...line(13, "d") }, { client: 1, ...line(14, "print('d')", "input") }, { client: 1, ...line(15, "e") });
      mock.ws.onConnection = (conn, u) => {
        roveGreeting(conn, u, mock.state);
        // live output right after the snapshot: one line already seen, one new, one repeat update
        conn.json({ type: "output", client: 1, lines: [line(12, "c"), line(16, "f"), line(11, "b", "print", { repeat: 2 })] });
      };
      c1.destroy();
      await until(() => events.filter((e) => e.type === "output").length >= 3);
      await sleep(50);
      const after = events.slice(events.findIndex((e, i) => i > 0 && e.type === "hello"));
      const kinds = after.map((e) => `${e.type}${e.change ? ":" + e.change + ":" + e.client.id : ""}${e.replayed ? "*" : ""}`);
      assert.deepEqual(kinds, ["hello", "session", "client:ended:2*", "client:added:3*", "clients", "output*", "output"]);
      const replayed = after.find((e) => e.type === "output" && e.replayed);
      assert.deepEqual(replayed.lines.map((l) => l.seq), [13, 15], "lines missed, without the input line or ones already seen");
      const live = after.find((e) => e.type === "output" && !e.replayed);
      assert.deepEqual(live.lines.map((l) => [l.seq, l.repeat ?? 1]), [[16, 1], [11, 2]], "the duplicate dropped, the repeat update kept");
      assert.ok(mock.requests.some((r) => r.path === "/api/v1/logs" && Number(r.query.after) <= 12));
      await s.close();
    });

    test("resume doesn't replay lines from before the stream started", async () => {
      mock.state.clients.set(1, client(1));
      const now = Date.now();
      // In the session's log before the stream opened (a client's start-up lines).
      mock.state.logs.push({ client: 1, seq: 1, ts: now - 60_000, level: "notice", text: "old 1" }, { client: 1, seq: 2, ts: now - 59_000, level: "print", text: "old 2" });
      const s = open();
      const out = [];
      s.on("output", (e) => out.push(...e.lines.map((l) => `${l.text}${e.replayed ? "*" : ""}`)));
      await s.ready;
      const c1 = mock.ws.connections[0];
      c1.json({ type: "output", client: 1, lines: [{ seq: 5, ts: now + 10, level: "print", text: "live" }] });
      await until(() => out.length === 1);
      mock.state.logs.push({ client: 1, seq: 5, ts: now + 10, level: "print", text: "live" }, { client: 1, seq: 6, ts: now + 20, level: "print", text: "missed" });
      c1.destroy();
      await until(() => out.length >= 2);
      await sleep(50);
      assert.deepEqual(out, ["live", "missed*"]);
      await s.close();
    });

    test("resume off: no replayed events", async () => {
      mock.state.clients.set(1, client(1));
      const s = open({ resume: false });
      const events = [];
      s.on("event", (e) => events.push(e));
      await s.ready;
      await until(() => events.some((e) => e.type === "clients"));
      mock.state.clients.set(2, client(2));
      mock.ws.connections[0].destroy();
      await until(() => events.filter((e) => e.type === "clients").length === 2);
      await sleep(30);
      assert.ok(!events.some((e) => e.replayed));
      assert.ok(!mock.requests.some((r) => r.path === "/api/v1/logs"));
      await s.close();
    });

    test("a relink (second snapshot on one connection) resets seq tracking", async () => {
      const s = open();
      const out = [];
      s.on("output", (e) => out.push(...e.lines.map((l) => l.seq)));
      await s.ready;
      const conn = mock.ws.connections[0];
      conn.json({ type: "output", client: 1, lines: [{ seq: 50, ts: 1, level: "print", text: "old session" }] });
      await until(() => out.length === 1);
      conn.json({ type: "clients", clients: [] });
      conn.json({ type: "output", client: 1, lines: [{ seq: 50, ts: 1, level: "print", text: "old session" }] });
      await until(() => out.length === 2);
      assert.deepEqual(out, [50, 50]);
      await s.close();
    });

    test("a slow async iterator drops the oldest events and says so with a gap", async () => {
      const s = open({ bufferSize: 3 });
      await s.ready;
      const it = s.iterate("pong", "gap");
      const conn = mock.ws.connections[0];
      for (let i = 0; i < 6; i++) conn.json({ type: "pong", n: i });
      await sleep(100);
      const first = await it.next();
      assert.equal(first.value.type, "gap");
      assert.equal(first.value.dropped, 3);
      const next = await it.next();
      assert.equal(next.value.n, 3);
      await it.return();
      await s.close();
    });

    test("waitFor times out, and rejects when the stream closes", async () => {
      const s = open();
      await s.ready;
      await assert.rejects(s.waitFor(() => false, { timeout: 30 }), /No matching event/);
      const w = s.waitFor(() => false);
      await s.close();
      await assert.rejects(w, ConnectionError);
    });
  });
}

describe("event stream (builtin only)", () => {
  test("a masked frame from the server is a protocol error: the stream reconnects", async () => {
    const s = rove().events.connect({ webSocket: "builtin", reconnect: fast });
    await s.ready;
    const codes = [];
    s.on("disconnect", (d) => codes.push(d.code));
    const conn = mock.ws.connections[0];
    // a masked text frame (servers must not mask)
    const payload = Buffer.from('{"type":"pong"}');
    const mask = Buffer.from([1, 2, 3, 4]);
    const masked = Buffer.from(payload.map((b, i) => b ^ mask[i & 3]));
    conn.socket.write(Buffer.concat([Buffer.from([0x81, 0x80 | payload.length]), mask, masked]));
    await until(() => mock.ws.handshakes === 2);
    assert.deepEqual(codes, [1002]);
    await s.close();
  });

  test("an abort signal closes the stream", async () => {
    const ac = new AbortController();
    const s = rove().events.connect({ webSocket: "builtin", signal: ac.signal });
    await s.ready;
    ac.abort();
    const info = await s.closed;
    assert.equal(info.error, undefined);
    assert.equal(s.state, "closed");
  });

  test("EventStream is exported for instanceof checks", () => {
    const s = rove().events.connect({ webSocket: "builtin", reconnect: false });
    assert.ok(s instanceof EventStream);
    return s.close();
  });
});
