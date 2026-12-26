// An in-process stand-in for Rove's API (HTTP + the event WebSocket) for the
// unit tests. It keeps a little state (clients, jobs, logs, accounts,
// webhooks) and answers like the real server; any route can be overridden
// per test. The WebSocket side has its own RFC 6455 server framing so tests
// can send fragmented messages, pings, close frames with or without a code,
// or cut the connection.
import { createHash } from "node:crypto";
import { createServer } from "node:http";

export const KEY = "rove_0123456789ab_" + "A".repeat(43);
export const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

export function client(id, over = {}) {
  return {
    id,
    label: over.sandbox === false ? "Main" : "sandbox",
    sandbox: true,
    state: "ready",
    status: "sandbox",
    phase: "sandbox",
    luau_ready: true,
    account: null,
    game: { place_id: null, job_id: null, name: "Local sandbox", private: false },
    started_at: 1766700000000,
    connected_at: 1766700001000,
    ended_at: null,
    end_reason: null,
    rejoin_at: null,
    memory_bytes: 1000,
    cpu_percent: 1,
    ping_ms: null,
    ...over,
  };
}

export function job(id, clients, state = "done") {
  return {
    job: id,
    state,
    created: 1766700000000,
    finished: state === "done" ? 1766700000100 : null,
    clients: clients.map((c) => ({ client: c, status: state === "done" ? "ok" : "running", values: state === "done" ? [{ type: "number", value: "42" }] : [], error: null, output: [], output_truncated: false })),
  };
}

const KEYINFO = { id: "0123456789ab", name: "test", scopes: ["read", "control", "execute", "accounts"], created: 1, hint: "rove_0123456789ab_…" };

export async function startMock() {
  const state = {
    clients: new Map(),
    nextId: 1,
    jobs: new Map(),
    logs: [],
    accounts: [],
    webhooks: [],
  };
  const requests = [];
  const overrides = [];
  const ws = {
    connections: [],
    /** (req, url) => null | { status, body, headers } */
    refuse: null,
    /** (conn, url) => void; default: Rove-like greeting */
    onConnection: null,
    handshakes: 0,
  };

  const routes = [
    ["GET", "/api/v1", () => ({ status: 200, body: { name: "Rove API", version: 1, docs: "https://docs.rove.wtf/rove-api" } })],
    ["GET", "/api/v1/status", () => ({ status: 200, body: { key: KEYINFO, user: { discord_id: "1", name: "tester" }, session: { linked: true, active: true, clients: state.clients.size, running: [...state.clients.values()].filter((c) => c.ended_at === null).length, max_clients: 3, idle_minutes: 10 }, server: { clients: 0, max_clients: 20 } } })],
    ["GET", "/api/v1/clients", () => ({ status: 200, body: { clients: [...state.clients.values()].sort((a, b) => a.id - b.id) } })],
    ["POST", "/api/v1/clients", ({ body }) => {
      const n = body.sandbox === true ? 1 : typeof body.sandbox === "number" ? body.sandbox : (body.accounts?.length ?? 1);
      const made = [];
      for (let i = 0; i < n; i++) {
        const c = client(state.nextId++, body.sandbox ? {} : { sandbox: false, state: "starting", status: "joining", phase: "allocating", luau_ready: false, account: { id: "a".repeat(32), user_id: 1, user_name: "main", display_name: "Main" }, game: { place_id: body.place_id, job_id: null, name: null, private: false } });
        state.clients.set(c.id, c);
        made.push(c);
      }
      return { status: 202, body: { batch: "abcdef0123", expected: n, clients: made, note: "Clients take 10-60 seconds to join. Watch GET /clients or the event stream." } };
    }],
    ["POST", "/api/v1/clients/stop", ({ body }) => {
      const ids = body.clients === "all" ? [...state.clients.values()].filter((c) => c.ended_at === null).map((c) => c.id) : Array.isArray(body.clients) ? body.clients : [body.clients];
      if (ids.length === 0) return { status: 409, body: { error: { code: "no_clients", message: "None of your clients is running" } } };
      for (const id of ids) {
        const c = state.clients.get(id);
        if (!c) return { status: 404, body: { error: { code: "client_not_found", message: `You have no client ${id}` } } };
      }
      for (const id of ids) Object.assign(state.clients.get(id), { state: "ended", status: "ended", ended_at: Date.now(), end_reason: "Left the game", luau_ready: false });
      return { status: 200, body: { stopping: ids } };
    }],
    ["GET", "/api/v1/clients/:id", ({ params }) => {
      const c = state.clients.get(Number(params.id));
      if (!/^\d+$/.test(params.id)) return { status: 400, body: { error: { code: "bad_request", message: "A client id is a number, like 3" } } };
      return c ? { status: 200, body: { client: c } } : { status: 404, body: { error: { code: "client_not_found", message: `You have no client ${params.id}` } } };
    }],
    ["DELETE", "/api/v1/clients/:id", ({ params }) => {
      const c = state.clients.get(Number(params.id));
      if (!c) return { status: 404, body: { error: { code: "client_not_found", message: `You have no client ${params.id}` } } };
      if (c.ended_at === null) return { status: 409, body: { error: { code: "client_running", message: "That client is still running; stop it first" } } };
      state.clients.delete(c.id);
      return { status: 204 };
    }],
    ["POST", "/api/v1/clients/:id/stop", ({ params }) => {
      const c = state.clients.get(Number(params.id));
      if (!c) return { status: 404, body: { error: { code: "client_not_found", message: `You have no client ${params.id}` } } };
      Object.assign(c, { state: "ended", status: "ended", ended_at: Date.now(), end_reason: "Left the game", luau_ready: false });
      return { status: 200, body: { stopping: [c.id] } };
    }],
    ["POST", "/api/v1/clients/:id/rejoin", ({ params, body }) => {
      const c = state.clients.get(Number(params.id));
      if (!c) return { status: 404, body: { error: { code: "client_not_found", message: `You have no client ${params.id}` } } };
      if (c.sandbox) return { status: 422, body: { error: { code: "rejected", message: "A sandbox doesn't join servers; launch a new one" } } };
      Object.assign(c, { state: "ended", ended_at: Date.now() });
      const n = client(state.nextId++, { ...c, id: undefined, state: "starting", ended_at: null });
      n.id = state.nextId - 1;
      state.clients.set(n.id, n);
      return { status: 202, body: { batch: "fedcba9876", replaces: c.id, same_server: body.same_server !== false && !!c.game.job_id, clients: [n] } };
    }],
    ["POST", "/api/v1/execute", ({ body }) => {
      if (typeof body.source !== "string") return { status: 400, body: { error: { code: "bad_request", message: 'Send the Luau to run as "source"' } } };
      const ids = body.clients === "all" ? [...state.clients.values()].filter((c) => c.ended_at === null).map((c) => c.id) : Array.isArray(body.clients) ? body.clients : [body.clients];
      if (ids.length === 0) return { status: 409, body: { error: { code: "no_clients", message: "None of your clients is running" } } };
      const id = "job_" + String(state.jobs.size + 1).padStart(16, "0");
      const j = job(id, ids);
      state.jobs.set(id, j);
      return { status: 200, body: j };
    }],
    ["GET", "/api/v1/jobs/:id", ({ params }) => {
      const j = state.jobs.get(params.id);
      if (!j) return { status: 404, body: { error: { code: "job_not_found", message: "No such job (job results are kept for 15 minutes, on the server that ran them)" } } };
      return { status: j.state === "done" ? 200 : 202, body: j };
    }],
    ["GET", "/api/v1/logs", ({ query }) => {
      if (query.q) {
        const hits = state.logs.filter((l) => l.text.toLowerCase().includes(query.q.toLowerCase()) && (!query.client || l.client === Number(query.client)) && (!query.before || l.seq < Number(query.before)));
        return { status: 200, body: { lines: hits.reverse().slice(0, 200), more: null, search: true } };
      }
      const after = Number(query.after ?? 0);
      const limit = Number(query.limit ?? 200);
      if (!(limit >= 1 && limit <= 1000)) return { status: 400, body: { error: { code: "bad_request", message: "limit is 1 to 1000" } } };
      const all = state.logs.filter((l) => (!query.client || l.client === Number(query.client)) && l.seq > after);
      const page = all.slice(0, limit);
      return { status: 200, body: { lines: page, next: page.length ? page[page.length - 1].seq : after, more: all.length > limit } };
    }],
    ["GET", "/api/v1/accounts", () => ({ status: 200, body: { accounts: state.accounts } })],
    ["GET", "/api/v1/webhooks", () => ({ status: 200, body: { webhooks: state.webhooks.map(({ secret, ...h }) => h), max: 5 } })],
    ["POST", "/api/v1/webhooks", ({ body }) => {
      if (state.webhooks.length >= 5) return { status: 409, body: { error: { code: "limit_reached", message: "You have 5 webhooks already; delete one first" } } };
      const h = { id: "wh_" + String(state.webhooks.length + 1).padStart(11, "0"), url: body.url, events: body.events ?? ["client", "job"], clients: body.clients ?? [], created: Date.now(), failures: 0, disabled: false, last_delivery: null };
      const generated = typeof body.secret !== "string";
      state.webhooks.push({ ...h, secret: generated ? "whsec_" + "0".repeat(48) : body.secret });
      return { status: 201, body: { webhook: generated ? { ...h, secret: "whsec_" + "0".repeat(48) } : h } };
    }],
    ["DELETE", "/api/v1/webhooks/:id", ({ params }) => {
      const i = state.webhooks.findIndex((h) => h.id === params.id);
      if (i < 0) return { status: 404, body: { error: { code: "webhook_not_found", message: "No such webhook" } } };
      state.webhooks.splice(i, 1);
      return { status: 204 };
    }],
    ["POST", "/api/v1/webhooks/:id/test", ({ params }) => {
      if (!state.webhooks.some((h) => h.id === params.id)) return { status: 404, body: { error: { code: "webhook_not_found", message: "No such webhook" } } };
      return { status: 200, body: { delivered: true, status: 200, error: null, delivery: "dl_0000000000000001" } };
    }],
  ];

  /** Every route that matches, overrides first. */
  function matches(method, path) {
    const out = [];
    for (const [m, pattern, handler] of [...overrides, ...routes]) {
      if (m !== method && !(m === "GET" && method === "HEAD")) continue;
      const pp = pattern.split("/");
      const ap = path.split("/");
      if (pp.length !== ap.length) continue;
      const params = {};
      let ok = true;
      for (let i = 0; i < pp.length; i++) {
        if (pp[i].startsWith(":")) params[pp[i].slice(1)] = decodeURIComponent(ap[i]);
        else if (pp[i] !== ap[i]) ok = false;
      }
      if (ok) out.push({ handler, params });
    }
    return out;
  }

  const server = createServer((req, res) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", async () => {
      const raw = Buffer.concat(chunks).toString("utf8");
      const u = new URL(req.url, "http://x");
      const entry = { method: req.method, path: u.pathname, query: Object.fromEntries(u.searchParams), headers: req.headers, raw, body: raw ? safeJson(raw) : undefined };
      requests.push(entry);
      const auth = req.headers.authorization;
      const found = matches(req.method, u.pathname);
      if (found.length === 0) {
        res.writeHead(404, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { code: "not_found", message: "There's no such API endpoint. See https://docs.rove.wtf/rove-api" } }));
        return;
      }
      if (u.pathname !== "/api/v1" && auth !== `Bearer ${KEY}`) {
        res.writeHead(401, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { code: "unauthorized", message: auth ? "That API key isn't valid (revoked, or mistyped)" : "Send your API key as: Authorization: Bearer rove_..." } }));
        return;
      }
      const count = requests.filter((r) => r.method === req.method && r.path === u.pathname).length;
      // A handler answers {status, body, headers}; undefined passes to the
      // next route (the default one); null means it dealt with the socket itself.
      let out;
      for (const f of found) {
        try {
          out = await f.handler({ req, res, params: f.params, query: entry.query, body: entry.body ?? {}, state, count, entry });
        } catch (e) {
          out = { status: 500, body: { error: { code: "internal", message: String(e) } } };
        }
        if (out !== undefined) break;
      }
      if (out === null || out === undefined) return;
      const headers = { ...(out.headers ?? {}) };
      if (out.status === 204 || out.body === undefined) {
        res.writeHead(out.status, headers);
        res.end(out.raw ?? "");
        return;
      }
      if (typeof out.body === "string") {
        res.writeHead(out.status, { "content-type": "text/plain", ...headers });
        res.end(out.body);
        return;
      }
      res.writeHead(out.status, { "content-type": "application/json", "cache-control": "no-store", ...headers });
      res.end(JSON.stringify(out.body));
    });
  });

  server.on("upgrade", (req, socket, head) => {
    ws.handshakes++;
    const u = new URL(req.url, "http://x");
    requests.push({ method: "GET", path: u.pathname, query: Object.fromEntries(u.searchParams), headers: req.headers, upgrade: true });
    const token = req.headers.authorization?.startsWith("Bearer ") ? req.headers.authorization.slice(7) : u.searchParams.get("token");
    let refusal = null;
    if (token !== KEY) refusal = { status: 401, body: { error: { code: "unauthorized", message: "That API key isn't valid (revoked, or mistyped)" } } };
    else if (ws.refuse) refusal = ws.refuse(req, u, ws.handshakes);
    if (refusal) {
      const body = JSON.stringify(refusal.body);
      const extra = Object.entries(refusal.headers ?? {}).map(([k, v]) => `${k}: ${v}\r\n`).join("");
      socket.end(`HTTP/1.1 ${refusal.status} Refused\r\ncontent-type: application/json\r\ncontent-length: ${Buffer.byteLength(body)}\r\n${extra}connection: close\r\n\r\n${body}`);
      return;
    }
    const accept = createHash("sha1").update(req.headers["sec-websocket-key"] + GUID).digest("base64");
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`);
    const conn = new ServerConn(socket, u, req);
    ws.connections.push(conn);
    if (head.length) conn.onData(head);
    if (ws.onConnection) ws.onConnection(conn, u);
    else roveGreeting(conn, u, state);
  });

  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const port = server.address().port;
  const mock = {
    port,
    url: `http://127.0.0.1:${port}/api/v1`,
    origin: `http://127.0.0.1:${port}`,
    state,
    requests,
    ws,
    /** Adds a route that wins over the defaults: handler(ctx) => {status, body, headers}, undefined (use the default), or null (handled). */
    route(method, path, handler) {
      overrides.unshift([method, path, handler]);
    },
    reset() {
      overrides.length = 0;
      requests.length = 0;
      ws.refuse = null;
      ws.onConnection = null;
      ws.handshakes = 0;
      state.clients.clear();
      state.nextId = 1;
      state.jobs.clear();
      state.logs.length = 0;
      state.accounts.length = 0;
      state.webhooks.length = 0;
      for (const c of ws.connections) c.destroy();
      ws.connections.length = 0;
    },
    last(method, path) {
      return [...requests].reverse().find((r) => r.method === method && (!path || r.path === path));
    },
    async close() {
      for (const c of ws.connections) c.destroy();
      server.closeAllConnections?.();
      await new Promise((r) => server.close(r));
    },
  };
  return mock;
}

function safeJson(s) {
  try {
    return JSON.parse(s);
  } catch {
    return s;
  }
}

/** What Rove sends first: hello, session active, a clients snapshot; pong for pings. */
export function roveGreeting(conn, u, state) {
  const kinds = (u.searchParams.get("kinds") || "client,output,job,batch").split(",");
  const filter = u.searchParams.get("clients") ? u.searchParams.get("clients").split(",").map(Number) : null;
  conn.json({ type: "hello", key: KEYINFO, kinds, clients: filter });
  conn.json({ type: "session", state: "active" });
  if (kinds.includes("client")) conn.json({ type: "clients", clients: [...(state?.clients.values() ?? [])].filter((c) => !filter || filter.includes(c.id)) });
  conn.onText = (t) => {
    if (t === "ping" || safeJson(t)?.type === "ping") conn.json({ type: "pong" });
  };
}

/** The server end of one WebSocket. */
export class ServerConn {
  constructor(socket, url, req) {
    this.socket = socket;
    this.url = url;
    this.req = req;
    this.buf = Buffer.alloc(0);
    this.received = [];
    this.frames = [];
    this.closed = null;
    this.onText = null;
    this.pongs = 0;
    this.unmaskedSeen = false;
    socket.on("data", (d) => this.onData(d));
    socket.on("close", () => {
      this.closed ??= { code: 1006 };
    });
    socket.on("error", () => {});
  }

  onData(d) {
    this.buf = Buffer.concat([this.buf, d]);
    for (;;) {
      if (this.buf.length < 2) return;
      const b0 = this.buf[0];
      const b1 = this.buf[1];
      let len = b1 & 0x7f;
      let off = 2;
      if (len === 126) {
        if (this.buf.length < 4) return;
        len = this.buf.readUInt16BE(2);
        off = 4;
      } else if (len === 127) {
        if (this.buf.length < 10) return;
        len = Number(this.buf.readBigUInt64BE(2));
        off = 10;
      }
      const masked = (b1 & 0x80) !== 0;
      if (!masked) this.unmaskedSeen = true;
      const maskLen = masked ? 4 : 0;
      if (this.buf.length < off + maskLen + len) return;
      const mask = masked ? this.buf.subarray(off, off + 4) : null;
      const payload = Buffer.from(this.buf.subarray(off + maskLen, off + maskLen + len));
      if (mask) for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
      this.buf = this.buf.subarray(off + maskLen + len);
      const op = b0 & 0x0f;
      this.frames.push({ fin: (b0 & 0x80) !== 0, op, masked, payload });
      if (op === 0x1) {
        const t = payload.toString("utf8");
        this.received.push(t);
        this.onText?.(t);
      } else if (op === 0x9) {
        this.raw(0xa, payload);
      } else if (op === 0xa) {
        this.pongs++;
      } else if (op === 0x8) {
        const code = payload.length >= 2 ? payload.readUInt16BE(0) : 1005;
        this.closed = { code, byClient: true };
        if (!this.closeSent) this.raw(0x8, payload.subarray(0, 2));
        this.socket.end();
      }
    }
  }

  raw(op, payload = Buffer.alloc(0), fin = true) {
    if (this.socket.destroyed) return;
    const len = payload.length;
    let head;
    if (len < 126) head = Buffer.from([(fin ? 0x80 : 0) | op, len]);
    else if (len < 65536) {
      head = Buffer.alloc(4);
      head[0] = (fin ? 0x80 : 0) | op;
      head[1] = 126;
      head.writeUInt16BE(len, 2);
    } else {
      head = Buffer.alloc(10);
      head[0] = (fin ? 0x80 : 0) | op;
      head[1] = 127;
      head.writeBigUInt64BE(BigInt(len), 2);
    }
    this.socket.write(Buffer.concat([head, payload]));
  }

  text(t, { fragments = 1 } = {}) {
    const b = Buffer.from(t, "utf8");
    if (fragments <= 1) return this.raw(0x1, b);
    const size = Math.ceil(b.length / fragments);
    for (let i = 0; i < fragments; i++) {
      const part = b.subarray(i * size, (i + 1) * size);
      this.raw(i === 0 ? 0x1 : 0x0, part, i === fragments - 1);
      if (i === 0) this.raw(0x9, Buffer.from("mid")); // a control frame between fragments
    }
  }

  json(v, opts) {
    this.text(JSON.stringify({ at: Date.now(), ...v }), opts);
  }

  ping(payload = Buffer.from("hi")) {
    this.raw(0x9, payload);
  }

  /** A Close frame; no code (as Rove sends) unless one is given. */
  close(code) {
    this.closeSent = true;
    let p = Buffer.alloc(0);
    if (code !== undefined) {
      p = Buffer.alloc(2);
      p.writeUInt16BE(code, 0);
    }
    this.raw(0x8, p);
    setTimeout(() => this.socket.end(), 50);
  }

  destroy() {
    this.socket.destroy();
  }
}
