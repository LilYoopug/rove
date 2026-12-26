// A WHATWG WebSocket (globalThis.WebSocket in Node 22+, Bun and Deno, or a
// class you pass, such as the `ws` package's) behind the stream's interface.
import { ConnectionError, TimeoutError } from "../errors.js";
import { abortReason, timeoutMs } from "../http.js";
import { redactUrl } from "./builtin.js";
import type { WebSocketConstructor, WebSocketLike, WsConnectOptions, WsConnection, WsHandlers } from "./types.js";

/** Thrown when a WHATWG WebSocket failed before opening: it can't say why (no status, no body). */
export class OpaqueHandshakeError extends ConnectionError {}

/** @internal */
export function globalWebSocket(): WebSocketConstructor | undefined {
  const ws = (globalThis as any).WebSocket;
  return typeof ws === "function" ? (ws as WebSocketConstructor) : undefined;
}

/**
 * Opens `opts.url` with a WHATWG WebSocket. `headers` go in the constructor's
 * second argument (`{ headers }`), which Node's undici, Bun and the `ws`
 * package accept; `queryAuth` callers put the key in the URL instead.
 */
export function connectWhatwg(Impl: WebSocketConstructor, opts: WsConnectOptions, transport: "global" | "custom", sendHeaders: boolean): Promise<WsConnection> {
  return new Promise<WsConnection>((resolve, reject) => {
    const shown = redactUrl(opts.url);
    let ws: WebSocketLike;
    try {
      ws = sendHeaders ? new Impl(opts.url, { headers: opts.headers }) : new Impl(opts.url);
    } catch (e) {
      reject(new ConnectionError(`Couldn't open a WebSocket to ${shown}`, { code: "connection_error", cause: e }));
      return;
    }
    let settled = false;
    const settle = (fn: () => void) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      opts.signal?.removeEventListener("abort", onAbort);
      fn();
    };
    const limit = timeoutMs(opts.timeout);
    const timer = limit === undefined ? undefined : setTimeout(() => {
      settle(() => reject(new TimeoutError(`The WebSocket handshake with ${shown} took over ${limit} ms`, { code: "timeout" })));
      try {
        ws.close();
      } catch {
        // already gone
      }
    }, limit);
    const onAbort = () => {
      settle(() => reject(abortReason(opts.signal!)));
      try {
        ws.close();
      } catch {
        // already gone
      }
    };
    if (opts.signal?.aborted) return onAbort();
    opts.signal?.addEventListener("abort", onAbort, { once: true });

    const conn = new WhatwgConnection(ws, transport);
    ws.onopen = () => settle(() => resolve(conn));
    ws.onerror = (ev: any) => {
      if (!settled) {
        // Some runtimes put the URL (with a ?token=) in the event's message.
        settle(() => reject(new OpaqueHandshakeError(`The WebSocket to ${shown} failed before opening${ev?.message ? ` (${redactUrl(String(ev.message))})` : ""}`, { code: "connection_error" })));
      }
    };
    ws.onclose = (ev) => {
      if (!settled) {
        settle(() => reject(new OpaqueHandshakeError(`The WebSocket to ${shown} closed before opening (code ${ev?.code})`, { code: "connection_error" })));
        return;
      }
      conn.closed(ev?.code ?? 1006, ev?.reason ?? "");
    };
    ws.onmessage = (ev) => conn.message(ev.data);
  });
}

class WhatwgConnection implements WsConnection {
  private handlers: WsHandlers | undefined;
  private pending: string[] = [];
  private finished: [number, string] | undefined;
  private done = false;

  constructor(
    private readonly ws: WebSocketLike,
    readonly transport: "global" | "custom",
  ) {}

  start(handlers: WsHandlers): void {
    if (this.handlers) return;
    this.handlers = handlers;
    for (const m of this.pending.splice(0)) handlers.onMessage(m);
    if (this.finished) this.report(...this.finished);
  }

  message(data: unknown): void {
    if (typeof data !== "string") return; // the API sends text only
    if (this.handlers) this.handlers.onMessage(data);
    else this.pending.push(data);
  }

  closed(code: number, reason: string): void {
    if (this.handlers) this.report(code, reason);
    else this.finished = [code, reason];
  }

  private report(code: number, reason: string): void {
    if (this.done) return;
    this.done = true;
    this.handlers!.onClose(code, reason);
  }

  send(text: string): void {
    if (this.ws.readyState === 1) this.ws.send(text);
  }

  close(code = 1000, reason = ""): void {
    try {
      this.ws.close(code, reason);
    } catch {
      this.ws.close();
    }
    // Some implementations never fire close when the peer doesn't answer.
    setTimeout(() => this.closed(1006, ""), 3500).unref?.();
  }

  terminate(): void {
    try {
      this.ws.close();
    } catch {
      // already gone
    }
    this.closed(1006, "");
  }
}
