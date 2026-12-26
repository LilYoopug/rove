// The event stream: GET /api/v1/events over WebSocket, with reconnects, a
// keepalive, typed events, callbacks and async iteration.
//
// What the server does (and doesn't): every message is one JSON text frame
// with `type` and `at`. Filters (`kinds`, `clients`) are fixed per socket.
// There are no event ids and no replay: after a reconnect you get `hello`,
// `session`, a fresh `clients` snapshot and live events. So "resume" here
// means what the protocol allows: this SDK compares the new snapshot with the
// last one and emits the client changes it missed (`replayed: true`), and
// reads output lines it missed back from GET /logs (also `replayed: true`).
// The server never sends a close code (clients see 1005, or 1006 when they
// close first); `closing` with reason `revoked` means the key is gone.
import {
  AuthenticationError,
  BadRequestError,
  ConflictError,
  ForbiddenError,
  NotLinkedError,
  RateLimitError,
  RoveError,
  ConnectionError,
  TimeoutError,
} from "./errors.js";
import { abortReason, backoff, sleep, timeoutMs } from "./http.js";
import type {
  Client,
  ClientChange,
  ClientEvent,
  ClientsEvent,
  EventKind,
  EventOf,
  GapEvent,
  HelloEvent,
  LogPage,
  OutputEvent,
  OutputLine,
  RoveEvent,
  RoveEventType,
} from "./types.js";
import { connectBuiltin } from "./ws/builtin.js";
import { OpaqueHandshakeError, connectWhatwg, globalWebSocket } from "./ws/global.js";
import type { WebSocketConstructor, WsConnection } from "./ws/types.js";

/** Which WebSocket to use: `"auto"` (the global one when there is one, else this SDK's own), `"builtin"`, `"global"`, or a WHATWG-style class (e.g. the `ws` package's). */
export type WebSocketOption = "auto" | "builtin" | "global" | WebSocketConstructor;

export interface ReconnectOptions {
  /** Attempts in a row before giving up (default: no limit). */
  maxAttempts?: number | undefined;
  /** First delay, ms (default 500); it doubles up to `maxDelay`, with jitter. */
  initialDelay?: number | undefined;
  /** Longest delay, ms (default 30000). */
  maxDelay?: number | undefined;
  /**
   * Keep trying while no Rove session is linked to the key's Discord account
   * (409 not_linked: someone has to open play.rove.wtf). Default true; false
   * makes that refusal end the stream with a {@link NotLinkedError}.
   */
  whenNotLinked?: boolean | undefined;
}

export interface EventStreamOptions {
  /** Only these kinds (default all four). `hello`, `session`, `gap`, `pong` and `closing` always come. */
  kinds?: readonly EventKind[] | undefined;
  /** Only these clients (also filters `job` events: sent if any of the job's clients matches). */
  clients?: readonly number[] | undefined;
  /** Reconnect after drops and refusals that can pass (default true). */
  reconnect?: boolean | ReconnectOptions | undefined;
  /**
   * Send `{"type":"ping"}` this often, ms (default 30000; `false` or `0`:
   * never). It keeps the Rove session in use and finds dead connections:
   * when nothing comes back within `pongTimeout`, the stream reconnects.
   */
  keepAlive?: number | false | undefined;
  /** ms to wait for an answer to a keepalive ping (default 15000; `0` or `Infinity`: wait as long as it takes). */
  pongTimeout?: number | undefined;
  /** After a reconnect, emit the client changes and output lines missed meanwhile (default true). */
  resume?: boolean | undefined;
  /** Events an async iterator keeps while its loop is busy; the oldest are dropped past it and a `gap` event with `dropped` says so (default 10000). */
  bufferSize?: number | undefined;
  /** Handshake timeout, ms (default 15000; `0` or `Infinity`: none). */
  connectTimeout?: number | undefined;
  /** Default `"auto"`. */
  webSocket?: WebSocketOption | undefined;
  /** Send the key in the Authorization header (default) or as `?token=` (for WebSockets that can't set headers). */
  auth?: "header" | "query" | undefined;
  /** Closes the stream when aborted. */
  signal?: AbortSignal | undefined;
}

export interface StreamOpenInfo {
  transport: WsConnection["transport"];
  /** True for every connection after the first. */
  reconnected: boolean;
}

export interface StreamDisconnectInfo {
  code: number;
  reason: string;
  willReconnect: boolean;
}

export interface StreamReconnectInfo {
  /** 1 for the first retry in a row. */
  attempt: number;
  /** ms until the next try. */
  delay: number;
  /** Why the last try failed (a refused handshake, a network error...), if it did. */
  error?: RoveError;
}

export interface StreamCloseInfo {
  /** The last close code seen (1005/1006 are normal after `close()` or `closing`). */
  code: number | undefined;
  reason: string;
  /** Set when the stream ended because of an error (a revoked key, a refusal that won't pass, too many attempts). */
  error?: RoveError;
}

/**
 * The callbacks `on()` takes: every server event type, `event` for all of
 * them, and the stream's own life: `open` (each connection), `disconnect`,
 * `reconnecting` (with the error that caused it, if any), `error` (the one
 * that ended the stream, or a failed read-back of missed output) and `close`.
 */
export type StreamEventMap = { [K in RoveEventType]: EventOf<K> } & {
  event: RoveEvent;
  open: StreamOpenInfo;
  disconnect: StreamDisconnectInfo;
  reconnecting: StreamReconnectInfo;
  error: RoveError;
  close: StreamCloseInfo;
};

/** @internal What the stream needs from the client (the key as a function, so inspecting a stream doesn't show it). */
export interface StreamDeps {
  baseUrl: string;
  apiKey: () => string;
  userAgent: string;
  logs(query: { client?: number | undefined; after: number; limit: number }): Promise<LogPage>;
}

const SIGNATURE_FIELDS = (c: Client) =>
  JSON.stringify([
    c.state,
    c.status,
    c.phase,
    c.luau_ready,
    c.game?.place_id ?? null,
    c.game?.job_id ?? null,
    c.ended_at,
    c.rejoin_at,
    c.account?.user_name ?? null,
    c.end_reason,
  ]);

const KINDS: readonly EventKind[] = ["client", "output", "job", "batch"];

/** @internal */
export function eventsUrl(baseUrl: string, opts: { kinds?: readonly EventKind[] | undefined; clients?: readonly number[] | undefined }, token?: string): string {
  const u = new URL(baseUrl.replace(/\/+$/, "") + "/events");
  u.protocol = u.protocol === "https:" ? "wss:" : u.protocol === "http:" ? "ws:" : u.protocol;
  if (opts.kinds && opts.kinds.length) u.searchParams.set("kinds", opts.kinds.join(","));
  if (opts.clients && opts.clients.length) u.searchParams.set("clients", opts.clients.join(","));
  if (token) u.searchParams.set("token", token);
  return u.toString();
}

function headerAuthWorks(): boolean {
  const g = globalThis as any;
  if (g.Deno) return false;
  return Boolean(g.Bun || g.process?.versions?.node);
}

interface Subscriber {
  types: Set<string> | undefined;
  queue: RoveEvent[];
  dropped: number;
  wake: ((r: IteratorResult<RoveEvent>) => void) | undefined;
  fail: ((e: unknown) => void) | undefined;
  done: boolean;
}

/**
 * A live connection to the event stream. Make one with `rove.events.connect()`.
 *
 * ```ts
 * const stream = rove.events.connect({ kinds: ["client", "job"] });
 * stream.on("client", (e) => console.log(e.change, e.client.id, e.client.state));
 * for await (const e of stream) { ... }   // or iterate
 * await stream.close();
 * ```
 */
export class EventStream implements AsyncIterable<RoveEvent> {
  /**
   * Resolves with the first `hello` once the greeting is complete: `hello`,
   * `session` and, when the session is attached and the stream gets client
   * events, the `clients` snapshot (so `stream.clients` is filled in).
   * Rejects if the stream ends before that (a 401, a 403...).
   */
  readonly ready: Promise<HelloEvent>;
  /** Resolves when the stream is over (after `close()`, a fatal error, or the reconnect attempts running out). Never rejects. */
  readonly closed: Promise<StreamCloseInfo>;

  private readonly listeners = new Map<string, Set<(v: any) => void>>();
  private readonly subscribers = new Set<Subscriber>();
  private readonly opts: Required<Pick<EventStreamOptions, "resume" | "bufferSize" | "connectTimeout" | "pongTimeout">> & EventStreamOptions;
  private readonly reconnect: Required<ReconnectOptions> | undefined;
  private readonly keepAlive: number | undefined;
  private readonly stop = new AbortController();
  private conn: WsConnection | undefined;
  private closing = false;
  private isClosed = false;
  private status: "connecting" | "open" | "reconnecting" | "closed" = "connecting";
  private fatal: RoveError | undefined;
  private readyResolve!: (h: HelloEvent) => void;
  private readyReject!: (e: unknown) => void;
  private closedResolve!: (i: StreamCloseInfo) => void;
  private helloSeen = false;
  private greeting: HelloEvent | undefined;
  private connections = 0;
  // resume state
  private known = new Map<number, Client>();
  private seen = new Map<number, { ts: number; repeat: number }>();
  private maxSeq = 0;
  private lastEventAt = 0;
  /** Server time (ms) the stream began following its session: older lines were never this stream's to deliver, so a resume doesn't replay them. */
  private floorAt = -Infinity;
  private reconnecting = false;
  private snapshotSeen = false;
  private held: OutputEvent[] | undefined;

  /** @internal */
  constructor(
    private readonly deps: StreamDeps,
    options: EventStreamOptions = {},
  ) {
    for (const k of options.kinds ?? []) {
      if (!KINDS.includes(k)) throw new BadRequestError(`There is no event kind ${String(k)}; kinds are client, output, job, batch`, { code: "invalid_request" });
    }
    for (const c of options.clients ?? []) {
      if (!Number.isInteger(c) || c < 0) throw new BadRequestError("clients is a list of client ids", { code: "invalid_request" });
    }
    this.opts = {
      resume: true,
      bufferSize: 10_000,
      connectTimeout: 15_000,
      pongTimeout: 15_000,
      ...options,
    };
    const r = options.reconnect ?? true;
    this.reconnect = r === false ? undefined : {
      maxAttempts: Infinity,
      initialDelay: 500,
      maxDelay: 30_000,
      whenNotLinked: true,
      ...(r === true ? {} : r),
    };
    // 0, Infinity and the like mean "never" (a timer would otherwise fire every millisecond).
    const keepAlive = options.keepAlive ?? 30_000;
    this.keepAlive = keepAlive === false ? undefined : timeoutMs(keepAlive);
    this.ready = new Promise<HelloEvent>((res, rej) => {
      this.readyResolve = res;
      this.readyReject = rej;
    });
    this.ready.catch(() => {});
    this.closed = new Promise<StreamCloseInfo>((res) => (this.closedResolve = res));
    if (options.signal) {
      if (options.signal.aborted) queueMicrotask(() => void this.close());
      else options.signal.addEventListener("abort", () => void this.close(), { once: true });
    }
    void this.run();
  }

  /** `connecting`, `open`, `reconnecting` or `closed`. */
  get state(): "connecting" | "open" | "reconnecting" | "closed" {
    return this.status;
  }

  /** The clients as of the latest snapshot and changes (only those the `clients` filter lets through). */
  get clients(): Client[] {
    return [...this.known.values()];
  }

  /** Listens for a server event type (`"client"`, `"output"`, `"job"`...), `"event"` (every event), or the stream's `"open"`, `"disconnect"`, `"reconnecting"`, `"error"` and `"close"`. */
  on<K extends keyof StreamEventMap>(type: K, listener: (value: StreamEventMap[K]) => void): this {
    let set = this.listeners.get(type);
    if (!set) this.listeners.set(type, (set = new Set()));
    set.add(listener);
    return this;
  }

  off<K extends keyof StreamEventMap>(type: K, listener: (value: StreamEventMap[K]) => void): this {
    this.listeners.get(type)?.delete(listener);
    return this;
  }

  once<K extends keyof StreamEventMap>(type: K, listener: (value: StreamEventMap[K]) => void): this {
    const wrap = (v: StreamEventMap[K]) => {
      this.off(type, wrap);
      listener(v);
    };
    return this.on(type, wrap);
  }

  /** Sends `{"type":"ping"}` now (the server answers `pong`; it counts as a use of your session). */
  ping(): void {
    this.conn?.send('{"type":"ping"}');
  }

  /** Resolves with the next event that matches; rejects with {@link TimeoutError} after `timeout` ms (default: no limit), or with the stream's error when it ends first. */
  waitFor<E extends RoveEvent = RoveEvent>(match: (e: RoveEvent) => boolean, options: { timeout?: number | undefined; signal?: AbortSignal | undefined } = {}): Promise<E> {
    return new Promise<E>((resolve, reject) => {
      const done = (fn: () => void) => {
        this.off("event", onEvent);
        this.off("close", onClose);
        if (timer) clearTimeout(timer);
        options.signal?.removeEventListener("abort", onAbort);
        fn();
      };
      const onEvent = (e: RoveEvent) => {
        let hit = false;
        try {
          hit = match(e);
        } catch (err) {
          return done(() => reject(err));
        }
        if (hit) done(() => resolve(e as E));
      };
      const onClose = (i: StreamCloseInfo) => done(() => reject(i.error ?? new ConnectionError("The event stream closed", { code: "stream_closed" })));
      const onAbort = () => done(() => reject(abortReason(options.signal!)));
      const limit = timeoutMs(options.timeout);
      const timer = limit !== undefined
        ? setTimeout(() => done(() => reject(new TimeoutError(`No matching event within ${limit} ms`, { code: "timeout" }))), limit)
        : undefined;
      if (this.isClosed) return onClose({ code: undefined, reason: "", ...(this.fatal ? { error: this.fatal } : {}) });
      if (options.signal?.aborted) return onAbort();
      options.signal?.addEventListener("abort", onAbort, { once: true });
      this.on("event", onEvent);
      this.on("close", onClose);
    });
  }

  /** Every event, as an async iterator: `for await (const e of stream)`. Ends when the stream closes (throws its error if it ended with one). */
  [Symbol.asyncIterator](): AsyncIterableIterator<RoveEvent> {
    return this.iterate();
  }

  /** Events of these types only, typed: `for await (const e of stream.iterate("client", "job"))`. */
  iterate<T extends RoveEventType>(...types: T[]): AsyncIterableIterator<EventOf<T>> {
    const sub: Subscriber = {
      types: types.length ? new Set<string>(types) : undefined,
      queue: [],
      dropped: 0,
      wake: undefined,
      fail: undefined,
      done: this.isClosed,
    };
    this.subscribers.add(sub);
    const stream = this;
    const it: AsyncIterableIterator<EventOf<T>> = {
      next(): Promise<IteratorResult<EventOf<T>>> {
        if (sub.dropped > 0) {
          const gap: GapEvent = { type: "gap", at: Date.now(), dropped: sub.dropped };
          sub.dropped = 0;
          if (!sub.types || sub.types.has("gap")) return Promise.resolve({ value: gap as EventOf<T>, done: false });
        }
        const head = sub.queue.shift();
        if (head) return Promise.resolve({ value: head as EventOf<T>, done: false });
        if (sub.done) {
          stream.subscribers.delete(sub);
          if (stream.fatal) return Promise.reject(stream.fatal);
          return Promise.resolve({ value: undefined, done: true });
        }
        return new Promise<IteratorResult<EventOf<T>>>((resolve, reject) => {
          sub.wake = resolve as (r: IteratorResult<RoveEvent>) => void;
          sub.fail = reject;
        });
      },
      return(): Promise<IteratorResult<EventOf<T>>> {
        sub.done = true;
        sub.queue.length = 0;
        stream.subscribers.delete(sub);
        return Promise.resolve({ value: undefined, done: true });
      },
      [Symbol.asyncIterator]() {
        return it;
      },
    };
    return it;
  }

  /** Closes the stream for good (no reconnect). Resolves when it is closed. */
  close(): Promise<StreamCloseInfo> {
    if (!this.closing) {
      this.closing = true;
      this.stop.abort();
      this.conn?.close(1000, "");
    }
    return this.closed;
  }

  // ---------- internals ----------

  private emit<K extends keyof StreamEventMap>(type: K, value: StreamEventMap[K]): void {
    const set = this.listeners.get(type);
    if (!set) return;
    for (const l of [...set]) {
      try {
        l(value);
      } catch (err) {
        queueMicrotask(() => {
          throw err;
        });
      }
    }
  }

  private dispatch(ev: RoveEvent): void {
    this.emit(ev.type, ev as never);
    this.emit("event", ev);
    for (const sub of this.subscribers) {
      if (sub.done || (sub.types && !sub.types.has(ev.type))) continue;
      if (sub.wake) {
        const w = sub.wake;
        sub.wake = sub.fail = undefined;
        w({ value: ev, done: false });
      } else {
        sub.queue.push(ev);
        if (sub.queue.length > this.opts.bufferSize) {
          sub.queue.shift();
          sub.dropped++;
        }
      }
    }
  }

  private async run(): Promise<void> {
    let attempt = 0;
    let last: { code: number; reason: string } | undefined;
    while (!this.closing) {
      let conn: WsConnection;
      try {
        conn = await this.connectOnce();
      } catch (e) {
        if (this.closing) break;
        const err = asRoveError(e);
        if (this.isFatal(err)) {
          this.fatal = err;
          break;
        }
        attempt++;
        if (!this.reconnect || attempt > this.reconnect.maxAttempts) {
          this.fatal = err;
          break;
        }
        const delay = this.delayFor(attempt, err);
        this.status = "reconnecting";
        this.emit("reconnecting", { attempt, delay, error: err });
        try {
          await sleep(delay, this.stop.signal);
        } catch {
          break;
        }
        continue;
      }
      if (this.closing) {
        conn.terminate();
        break;
      }
      const openedAt = Date.now();
      this.conn = conn;
      this.connections++;
      this.reconnecting = this.connections > 1;
      this.snapshotSeen = false;
      this.status = "open";
      this.emit("open", { transport: conn.transport, reconnected: this.reconnecting });
      last = await this.pump(conn);
      this.conn = undefined;
      if (this.held) this.flushHeld();
      if (this.closing || this.fatal) break;
      if (Date.now() - openedAt > 10_000) attempt = 0;
      attempt++;
      const can = this.reconnect && attempt <= this.reconnect.maxAttempts;
      this.emit("disconnect", { code: last.code, reason: last.reason, willReconnect: Boolean(can) });
      if (!can) {
        if (this.reconnect) this.fatal = new ConnectionError(`The event stream dropped ${attempt - 1} times in a row; gave up`, { code: "stream_closed" });
        break;
      }
      const delay = this.delayFor(attempt);
      this.status = "reconnecting";
      this.emit("reconnecting", { attempt, delay });
      try {
        await sleep(delay, this.stop.signal);
      } catch {
        break;
      }
    }
    this.finish(last);
  }

  private finish(last: { code: number; reason: string } | undefined): void {
    if (this.isClosed) return;
    this.isClosed = true;
    this.status = "closed";
    const info: StreamCloseInfo = { code: last?.code, reason: last?.reason ?? "", ...(this.fatal ? { error: this.fatal } : {}) };
    if (!this.helloSeen) this.readyReject(this.fatal ?? new ConnectionError("The event stream closed before it opened", { code: "stream_closed" }));
    for (const sub of this.subscribers) {
      sub.done = true;
      if (sub.wake && sub.queue.length === 0 && sub.dropped === 0) {
        const w = sub.wake;
        const f = sub.fail;
        sub.wake = sub.fail = undefined;
        this.subscribers.delete(sub);
        if (this.fatal) f?.(this.fatal);
        else w({ value: undefined, done: true });
      }
    }
    if (this.fatal) this.emit("error", this.fatal);
    this.emit("close", info);
    this.closedResolve(info);
  }

  private isFatal(err: RoveError): boolean {
    if (err instanceof AuthenticationError || err instanceof ForbiddenError || err instanceof BadRequestError) return true;
    if (err instanceof NotLinkedError) return !this.reconnect?.whenNotLinked;
    if (err instanceof ConflictError) return false;
    if (err instanceof RoveError && err.code === "missing_api_key") return true;
    // Any other answer that isn't an upgrade, a 408/429 or a 5xx won't change by trying again:
    // a 404 or a 200 page means the base URL isn't Rove's API.
    const s = err.status;
    if (s !== undefined && s < 500 && s !== 408 && s !== 429) return true;
    return false;
  }

  private delayFor(attempt: number, err?: RoveError): number {
    const r = this.reconnect!;
    let d = Math.min(r.maxDelay, backoff(attempt - 1, r.initialDelay, r.maxDelay));
    if (err instanceof RateLimitError && err.retryAfter !== undefined) d = Math.max(d, err.retryAfter * 1000);
    if (err instanceof NotLinkedError) d = Math.max(d, Math.min(r.maxDelay, 5000));
    return d;
  }

  private connectOnce(): Promise<WsConnection> {
    const choice = this.opts.webSocket ?? "auto";
    const G = globalWebSocket();
    const useGlobal = typeof choice === "function" || choice === "global" || (choice === "auto" && G !== undefined);
    const query = this.opts.auth === "query" || (useGlobal && this.opts.auth === undefined && typeof choice !== "function" && !headerAuthWorks());
    const url = eventsUrl(this.deps.baseUrl, this.opts, query ? this.deps.apiKey() : undefined);
    const headers: Record<string, string> = { "user-agent": this.deps.userAgent };
    if (!query) headers.authorization = `Bearer ${this.deps.apiKey()}`;
    const base = { url, headers, timeout: this.opts.connectTimeout, signal: this.stop.signal };
    if (choice === "builtin" || (choice === "auto" && !G)) return connectBuiltin(base);
    const Impl = typeof choice === "function" ? choice : G;
    if (!Impl) return Promise.reject(new ConnectionError("This runtime has no global WebSocket; use webSocket: \"builtin\"", { code: "connection_error" }));
    return connectWhatwg(Impl, base, typeof choice === "function" ? "custom" : "global", !query).catch((e: unknown) => {
      // The global WebSocket can't say why a handshake failed. Make it
      // ourselves: a refusal then comes back typed (401, 409, 429 + Retry-After...),
      // and if it works now, the stream carries on over that connection.
      if (e instanceof OpaqueHandshakeError && !this.closing) {
        const headersAuth: Record<string, string> = { "user-agent": this.deps.userAgent, authorization: `Bearer ${this.deps.apiKey()}` };
        return connectBuiltin({ ...base, url: eventsUrl(this.deps.baseUrl, this.opts), headers: headersAuth });
      }
      throw e;
    });
  }

  private pump(conn: WsConnection): Promise<{ code: number; reason: string }> {
    return new Promise((resolve) => {
      let alive = true;
      let ka: ReturnType<typeof setInterval> | undefined;
      let deadline: ReturnType<typeof setTimeout> | undefined;
      const heard = () => {
        alive = true;
        if (deadline) {
          clearTimeout(deadline);
          deadline = undefined;
        }
      };
      if (this.keepAlive !== undefined) {
        const pongTimeout = timeoutMs(this.opts.pongTimeout);
        ka = setInterval(() => {
          alive = false;
          conn.send('{"type":"ping"}');
          if (pongTimeout !== undefined) {
            deadline ??= setTimeout(() => {
              if (!alive) conn.terminate();
            }, pongTimeout);
          }
        }, this.keepAlive);
      }
      conn.start({
        onMessage: (text) => {
          heard();
          this.onMessage(text);
        },
        onPing: heard,
        onClose: (code, reason) => {
          if (ka) clearInterval(ka);
          if (deadline) clearTimeout(deadline);
          resolve({ code, reason });
        },
      });
    });
  }

  private onMessage(text: string): void {
    let ev: any;
    try {
      ev = JSON.parse(text);
    } catch {
      return;
    }
    if (!ev || typeof ev !== "object" || typeof ev.type !== "string") return;
    if (typeof ev.at === "number") this.lastEventAt = ev.at;
    switch (ev.type) {
      case "hello":
        this.greeting = ev as HelloEvent;
        if (this.floorAt === -Infinity && typeof ev.at === "number") this.floorAt = ev.at;
        if (this.reconnecting && this.opts.resume && this.wants("output")) {
          // Hold live output until the missed lines are read back.
          this.held = [];
          if (!this.wants("client")) queueMicrotask(() => void this.backfill(true));
        }
        break;
      case "clients":
        this.onSnapshot(ev as ClientsEvent);
        this.greeted();
        return;
      case "session":
        // The greeting is hello, session, then (attached, with client events) a clients snapshot.
        if ((ev as { state: string }).state !== "active" || !this.wants("client")) queueMicrotask(() => this.greeted());
        break;
      case "client": {
        const c = ev as ClientEvent;
        if (c.change === "removed") this.known.delete(c.client.id);
        else this.known.set(c.client.id, c.client);
        break;
      }
      case "output": {
        if (this.held) {
          this.held.push(ev as OutputEvent);
          return;
        }
        const out = this.fresh(ev as OutputEvent);
        if (!out) return;
        ev = out;
        break;
      }
      case "closing":
        if (ev.reason === "revoked") this.fatal = new AuthenticationError("The API key was revoked; the server closed the event stream", { code: "revoked" });
        break;
      default:
        break;
    }
    this.dispatch(ev as RoveEvent);
  }

  /** Resolves `ready` once the first connection's greeting is complete. */
  private greeted(): void {
    if (this.helloSeen || !this.greeting) return;
    this.helloSeen = true;
    this.readyResolve(this.greeting);
  }

  private wants(kind: EventKind): boolean {
    return !this.opts.kinds || this.opts.kinds.length === 0 || this.opts.kinds.includes(kind);
  }

  private onSnapshot(ev: ClientsEvent): void {
    const prev = this.known;
    const next = new Map<number, Client>(ev.clients.map((c) => [c.id, c]));
    const firstOnThisConnection = !this.snapshotSeen;
    this.snapshotSeen = true;
    if (firstOnThisConnection && this.reconnecting) {
      const same = sameSession(prev, next);
      if (!same) this.followNewSession(ev);
      if (same && this.opts.resume) {
        for (const [id, c] of next) {
          const old = prev.get(id);
          let change: ClientChange | undefined;
          if (!old) change = "added";
          else if (SIGNATURE_FIELDS(old) !== SIGNATURE_FIELDS(c)) change = old.ended_at === null && c.ended_at !== null ? "ended" : "updated";
          if (change) this.dispatch({ type: "client", at: ev.at, change, client: c, replayed: true });
        }
        for (const [id, c] of prev) {
          if (!next.has(id)) this.dispatch({ type: "client", at: ev.at, change: "removed", client: c, replayed: true });
        }
      }
      this.known = next;
      this.dispatch(ev);
      if (this.held) {
        if (same) void this.backfill(true);
        else this.flushHeld();
      }
      return;
    }
    if (!firstOnThisConnection) {
      // A relink: the stream now follows another session (seq numbers start over there).
      this.followNewSession(ev);
    }
    this.known = next;
    this.dispatch(ev);
  }

  /** Forgets the output of the session followed so far: `ev` is the first snapshot of another one. */
  private followNewSession(ev: ClientsEvent): void {
    this.seen.clear();
    this.maxSeq = 0;
    if (typeof ev.at === "number") this.floorAt = ev.at;
  }

  /** The lines of `ev` not delivered yet (a repeat that grew counts as new). */
  private fresh(ev: OutputEvent): OutputEvent | undefined {
    const lines: OutputLine[] = [];
    for (const l of ev.lines) if (this.accept(l)) lines.push(l);
    if (lines.length === 0) return undefined;
    return lines.length === ev.lines.length ? ev : { ...ev, lines };
  }

  private accept(l: OutputLine): boolean {
    const had = this.seen.get(l.seq);
    const repeat = l.repeat ?? 1;
    if (had && had.ts === l.ts && had.repeat >= repeat) return false;
    this.seen.set(l.seq, { ts: l.ts, repeat });
    if (l.seq > this.maxSeq) this.maxSeq = l.seq;
    if (this.seen.size > 20_000) {
      const floor = this.maxSeq - 10_000;
      for (const k of this.seen.keys()) if (k < floor) this.seen.delete(k);
    }
    return true;
  }

  private async backfill(sameSession: boolean): Promise<void> {
    if (!sameSession) return this.flushHeld();
    const want = this.opts.clients && this.opts.clients.length ? new Set(this.opts.clients) : undefined;
    const single = want && want.size === 1 ? [...want][0] : undefined;
    // Lines from before the stream started are not "missed"; with no line seen yet, neither are lines well before the drop.
    const floorTs = Math.max(this.floorAt, this.maxSeq === 0 ? this.lastEventAt - 2000 : -Infinity);
    const lines: Array<OutputLine & { client: number }> = [];
    try {
      let after = Math.max(0, this.maxSeq - 2000);
      for (let page = 0; page < 10 && !this.closing; page++) {
        const p = await this.deps.logs({ client: single, after, limit: 1000 });
        for (const l of p.lines) {
          if (l.level === "input" || l.ts < floorTs) continue;
          if (want && !want.has(l.client)) continue;
          lines.push(l);
        }
        if (!p.more || p.next <= after) break;
        after = p.next;
      }
    } catch (e) {
      this.emit("error", asRoveError(e));
    }
    lines.sort((a, b) => a.seq - b.seq);
    let cur: OutputEvent | undefined;
    for (const { client, ...line } of lines) {
      if (!this.accept(line)) continue;
      if (!cur || cur.client !== client) {
        if (cur) this.dispatch(cur);
        cur = { type: "output", at: line.ts, client, lines: [], replayed: true };
      }
      cur.lines.push(line);
      cur.at = Math.max(cur.at, line.ts);
    }
    if (cur) this.dispatch(cur);
    this.flushHeld();
  }

  private flushHeld(): void {
    const held = this.held;
    this.held = undefined;
    for (const ev of held ?? []) {
      const out = this.fresh(ev);
      if (out) this.dispatch(out);
    }
  }
}

function sameSession(prev: Map<number, Client>, next: Map<number, Client>): boolean {
  if (prev.size === 0 || next.size === 0) return true;
  let maxPrev = 0;
  for (const [id, c] of prev) {
    maxPrev = Math.max(maxPrev, id);
    const n = next.get(id);
    if (n && n.sandbox === c.sandbox && (n.account?.id ?? null) === (c.account?.id ?? null)) return true;
  }
  for (const id of next.keys()) if (id <= maxPrev) return false;
  return true;
}

function asRoveError(e: unknown): RoveError {
  if (e instanceof RoveError) return e;
  if (e instanceof Error && e.name === "AbortError") return new RoveError("Aborted", { code: "aborted", cause: e });
  return new ConnectionError(e instanceof Error ? e.message : String(e), { code: "connection_error", cause: e });
}
