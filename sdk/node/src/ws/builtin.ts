// A small RFC 6455 WebSocket client over node:http / node:https, with no
// dependencies. It makes the handshake itself, so a refusal (401, 403, 409,
// 429 with Retry-After...) comes back as the API's typed error with its JSON,
// which WHATWG WebSockets can't report. Client frames are masked; server
// frames must not be. Handles fragmentation, ping/pong, close codes, UTF-8
// validation and a size limit.
import { Buffer } from "node:buffer";
import { createHash, randomBytes } from "node:crypto";
import { request as httpRequest, type IncomingMessage } from "node:http";
import { request as httpsRequest } from "node:https";
import type { Socket } from "node:net";
import { ConnectionError, TimeoutError, errorFromResponse } from "../errors.js";
import { abortReason, parseRetryAfter, timeoutMs } from "../http.js";
import type { WsConnectOptions, WsConnection, WsHandlers } from "./types.js";

const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const DEFAULT_MAX_PAYLOAD = 64 * 1024 * 1024;

/** @internal The URL with any `token=` value hidden, for error messages. */
export function redactUrl(url: string): string {
  return url.replace(/([?&]token=)[^&#]*/gi, "$1[hidden]");
}

/** Opens a WebSocket with this SDK's own client. Rejects with the API's typed error when the server refuses the handshake. */
export function connectBuiltin(opts: WsConnectOptions): Promise<WsConnection> {
  return new Promise<WsConnection>((resolve, reject) => {
    let u: URL;
    try {
      u = new URL(opts.url);
    } catch (e) {
      reject(new ConnectionError(`Not a WebSocket URL: ${redactUrl(opts.url)}`, { code: "connection_error", cause: e }));
      return;
    }
    const secure = u.protocol === "wss:" || u.protocol === "https:";
    const key = randomBytes(16).toString("base64");
    const shown = redactUrl(opts.url);
    let settled = false;
    const settle = (fn: () => void) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      opts.signal?.removeEventListener("abort", onAbort);
      fn();
    };
    const host = u.hostname.startsWith("[") ? u.hostname.slice(1, -1) : u.hostname;
    const req = (secure ? httpsRequest : httpRequest)({
      host,
      port: u.port ? Number(u.port) : secure ? 443 : 80,
      path: (u.pathname || "/") + u.search,
      method: "GET",
      agent: false,
      headers: {
        ...opts.headers,
        connection: "Upgrade",
        upgrade: "websocket",
        "sec-websocket-version": "13",
        "sec-websocket-key": key,
      },
      ...(secure ? { servername: host } : {}),
    });
    const limit = timeoutMs(opts.timeout);
    const timer = limit === undefined ? undefined : setTimeout(() => {
      settle(() => reject(new TimeoutError(`The WebSocket handshake with ${shown} took over ${limit} ms`, { code: "timeout", method: "GET", url: shown })));
      req.destroy();
    }, limit);
    const onAbort = () => {
      settle(() => reject(abortReason(opts.signal!)));
      req.destroy();
    };
    if (opts.signal?.aborted) return onAbort();
    opts.signal?.addEventListener("abort", onAbort, { once: true });

    req.on("upgrade", (res: IncomingMessage, socket: Socket, head: Buffer) => {
      const expected = createHash("sha1").update(key + GUID).digest("base64");
      const accept = res.headers["sec-websocket-accept"];
      const upgrade = String(res.headers.upgrade ?? "").toLowerCase();
      if (res.statusCode !== 101 || upgrade !== "websocket" || accept !== expected) {
        socket.destroy();
        settle(() => reject(new ConnectionError(`${shown} answered the WebSocket handshake wrongly (status ${res.statusCode})`, { code: "connection_error", status: res.statusCode })));
        return;
      }
      if (settled) {
        socket.destroy();
        return;
      }
      settle(() => resolve(new BuiltinConnection(socket, head, opts.maxPayload ?? DEFAULT_MAX_PAYLOAD)));
    });
    req.on("response", (res: IncomingMessage) => {
      const chunks: Buffer[] = [];
      let size = 0;
      res.on("data", (c: Buffer) => {
        size += c.length;
        if (size <= 65536) chunks.push(c);
      });
      res.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        let body: unknown = text;
        try {
          body = text ? JSON.parse(text) : undefined;
        } catch {
          // not JSON; keep the text
        }
        const retry = res.headers["retry-after"];
        settle(() =>
          reject(
            errorFromResponse(res.statusCode ?? 0, body, {
              method: "GET",
              url: shown,
              retryAfter: parseRetryAfter(Array.isArray(retry) ? retry[0] : retry),
              requestId: typeof res.headers["x-request-id"] === "string" ? res.headers["x-request-id"] : undefined,
            }),
          ),
        );
      });
      res.on("error", (e) => settle(() => reject(new ConnectionError(`The handshake answer from ${shown} broke off`, { code: "connection_error", cause: e }))));
    });
    req.on("error", (e: Error & { code?: string }) => {
      settle(() => reject(new ConnectionError(`Couldn't connect to ${shown} (${e.code ?? e.message})`, { code: "connection_error", method: "GET", url: shown, cause: e })));
    });
    req.end();
  });
}

const Op = {
  Continuation: 0x0,
  Text: 0x1,
  Binary: 0x2,
  Close: 0x8,
  Ping: 0x9,
  Pong: 0xa,
} as const;

/** Close codes a peer may send (RFC 6455 7.4). */
function validCloseCode(code: number): boolean {
  return (code >= 1000 && code <= 1003) || (code >= 1007 && code <= 1014) || (code >= 3000 && code <= 4999);
}

/** @internal */
export class BuiltinConnection implements WsConnection {
  readonly transport = "builtin" as const;
  private handlers: WsHandlers | undefined;
  private chunks: Buffer[] = [];
  private buffered = 0;
  private fragments: Buffer[] = [];
  private fragmentSize = 0;
  private fragmentOp = 0;
  private closeSent = false;
  private finished = false;
  private peerCode: number | undefined;
  private peerReason = "";
  private ownCode: number | undefined;
  private closeTimer: ReturnType<typeof setTimeout> | undefined;
  private readonly decoder = new TextDecoder("utf-8", { fatal: true });

  constructor(
    private readonly socket: Socket,
    private readonly head: Buffer,
    private readonly maxPayload: number,
  ) {
    socket.setNoDelay(true);
    socket.setTimeout(0);
    socket.setKeepAlive(true, 30_000);
    socket.on("error", () => {
      // "close" follows and reports it
    });
    socket.on("close", () => this.finish());
    socket.on("end", () => {
      if (!this.socket.destroyed) this.socket.end();
    });
  }

  start(handlers: WsHandlers): void {
    if (this.handlers) return;
    this.handlers = handlers;
    if (this.finished) {
      handlers.onClose(this.closeCode(), this.peerReason);
      return;
    }
    if (this.head.length) this.onData(this.head);
    this.socket.on("data", (d: Buffer) => this.onData(d));
    if (this.socket.destroyed) this.finish();
  }

  send(text: string): void {
    this.write(Op.Text, Buffer.from(text, "utf8"));
  }

  close(code = 1000, reason = ""): void {
    if (this.finished) return;
    if (!this.closeSent) {
      this.ownCode = code;
      this.sendClose(code, reason);
    }
    this.closeTimer ??= setTimeout(() => this.socket.destroy(), 3000);
  }

  terminate(): void {
    this.socket.destroy();
    this.finish();
  }

  private sendClose(code: number, reason: string): void {
    this.closeSent = true;
    let payload: Buffer;
    if (code === 1005) payload = Buffer.alloc(0);
    else {
      const r = Buffer.from(reason, "utf8").subarray(0, 123);
      payload = Buffer.alloc(2 + r.length);
      payload.writeUInt16BE(code, 0);
      r.copy(payload, 2);
    }
    this.write(Op.Close, payload);
  }

  private write(op: number, payload: Buffer): void {
    if (this.socket.destroyed || (this.closeSent && op !== Op.Close)) return;
    const len = payload.length;
    const headLen = len < 126 ? 2 : len < 65536 ? 4 : 10;
    const frame = Buffer.allocUnsafe(headLen + 4 + len);
    frame[0] = 0x80 | op;
    if (len < 126) frame[1] = 0x80 | len;
    else if (len < 65536) {
      frame[1] = 0x80 | 126;
      frame.writeUInt16BE(len, 2);
    } else {
      frame[1] = 0x80 | 127;
      frame.writeUInt32BE(Math.floor(len / 2 ** 32), 2);
      frame.writeUInt32BE(len >>> 0, 6);
    }
    const mask = randomBytes(4);
    mask.copy(frame, headLen);
    const start = headLen + 4;
    for (let i = 0; i < len; i++) frame[start + i] = payload[i]! ^ mask[i & 3]!;
    this.socket.write(frame);
  }

  /** The first `n` buffered bytes, without consuming them (null when fewer are buffered). */
  private peek(n: number): Buffer | null {
    if (this.buffered < n) return null;
    if (this.chunks[0]!.length < n) {
      const all = Buffer.concat(this.chunks, this.buffered);
      this.chunks = [all];
    }
    return this.chunks[0]!;
  }

  private consume(n: number): Buffer {
    this.buffered -= n;
    const first = this.chunks[0]!;
    if (first.length === n) {
      this.chunks.shift();
      return first;
    }
    if (first.length > n) {
      this.chunks[0] = first.subarray(n);
      return first.subarray(0, n);
    }
    const out = Buffer.allocUnsafe(n);
    let off = 0;
    while (off < n) {
      const c = this.chunks[0]!;
      const take = Math.min(c.length, n - off);
      c.copy(out, off, 0, take);
      off += take;
      if (take === c.length) this.chunks.shift();
      else this.chunks[0] = c.subarray(take);
    }
    return out;
  }

  private onData(d: Buffer): void {
    if (this.finished) return;
    this.chunks.push(d);
    this.buffered += d.length;
    for (;;) {
      if (this.finished) return;
      const h = this.peek(2);
      if (!h) return;
      const b0 = h[0]!;
      const b1 = h[1]!;
      const fin = (b0 & 0x80) !== 0;
      const op = b0 & 0x0f;
      if (b0 & 0x70) return this.fail(1002, "Reserved bits set");
      if (b1 & 0x80) return this.fail(1002, "The server masked a frame");
      let len = b1 & 0x7f;
      let headLen = 2;
      if (len === 126) {
        const x = this.peek(4);
        if (!x) return;
        len = x.readUInt16BE(2);
        headLen = 4;
      } else if (len === 127) {
        const x = this.peek(10);
        if (!x) return;
        const hi = x.readUInt32BE(2);
        const lo = x.readUInt32BE(6);
        if (hi > 0x1fffff) return this.fail(1009, "Frame too large");
        len = hi * 2 ** 32 + lo;
        headLen = 10;
      }
      const control = op >= 0x8;
      if (control && (!fin || len > 125)) return this.fail(1002, "Bad control frame");
      if (!control && (op === Op.Continuation ? this.fragmentSize : 0) + len > this.maxPayload) return this.fail(1009, "Message too large");
      if (this.buffered < headLen + len) return;
      this.consume(headLen);
      const payload = len ? this.consume(len) : Buffer.alloc(0);
      this.onFrame(fin, op, payload);
    }
  }

  private onFrame(fin: boolean, op: number, payload: Buffer): void {
    switch (op) {
      case Op.Text:
      case Op.Binary:
        if (this.fragmentOp) return this.fail(1002, "A new message began inside a fragmented one");
        if (fin) return this.deliver(op, payload);
        this.fragmentOp = op;
        this.fragments = [payload];
        this.fragmentSize = payload.length;
        return;
      case Op.Continuation:
        if (!this.fragmentOp) return this.fail(1002, "Continuation without a message");
        this.fragments.push(payload);
        this.fragmentSize += payload.length;
        if (fin) {
          const whole = Buffer.concat(this.fragments, this.fragmentSize);
          const kind = this.fragmentOp;
          this.fragments = [];
          this.fragmentSize = 0;
          this.fragmentOp = 0;
          this.deliver(kind, whole);
        }
        return;
      case Op.Ping:
        this.write(Op.Pong, payload);
        this.handlers?.onPing?.();
        return;
      case Op.Pong:
        return;
      case Op.Close: {
        if (payload.length === 1) return this.fail(1002, "Bad close frame");
        let code = 1005;
        let reason = "";
        if (payload.length >= 2) {
          code = payload.readUInt16BE(0);
          if (!validCloseCode(code)) return this.fail(1002, "Bad close code");
          try {
            reason = this.decoder.decode(payload.subarray(2));
          } catch {
            return this.fail(1007, "Close reason isn't UTF-8");
          }
        }
        this.peerCode = code;
        this.peerReason = reason;
        if (!this.closeSent) this.sendClose(code === 1005 ? 1005 : code, "");
        this.socket.end();
        this.closeTimer ??= setTimeout(() => this.socket.destroy(), 3000);
        return;
      }
      default:
        return this.fail(1002, `Unknown opcode ${op}`);
    }
  }

  private deliver(op: number, payload: Buffer): void {
    if (op !== Op.Text) return; // the API sends text only
    let text: string;
    try {
      text = this.decoder.decode(payload);
    } catch {
      return this.fail(1007, "A text message isn't UTF-8");
    }
    this.handlers?.onMessage(text);
  }

  private fail(code: number, reason: string): void {
    if (this.finished) return;
    this.peerCode ??= code;
    this.peerReason ||= reason;
    if (!this.closeSent) this.sendClose(code, reason);
    this.socket.end();
    this.closeTimer ??= setTimeout(() => this.socket.destroy(), 1000);
  }

  private finish(): void {
    if (this.finished) return;
    this.finished = true;
    if (this.closeTimer) clearTimeout(this.closeTimer);
    if (!this.socket.destroyed) this.socket.destroy();
    this.handlers?.onClose(this.closeCode(), this.peerReason);
  }

  private closeCode(): number {
    return this.peerCode ?? this.ownCode ?? 1006;
  }
}
