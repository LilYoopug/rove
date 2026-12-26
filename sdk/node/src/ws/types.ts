/** What the event stream needs from a WebSocket connection, whichever implementation made it. */
export interface WsConnection {
  /** `builtin` (this SDK's RFC 6455 client), `global` (`globalThis.WebSocket`) or `custom` (a class you passed). */
  readonly transport: "builtin" | "global" | "custom";
  /** Starts delivering: nothing is delivered before this is called. */
  start(handlers: WsHandlers): void;
  send(text: string): void;
  /** A clean close (Close frame), then the socket is dropped if the peer doesn't answer in a few seconds. */
  close(code?: number, reason?: string): void;
  /** Drops the connection at once. */
  terminate(): void;
}

export interface WsHandlers {
  onMessage(text: string): void;
  /** Called once, when the connection is gone. `code` 1005 = no code in the Close frame, 1006 = no Close frame. */
  onClose(code: number, reason: string): void;
  /** A WebSocket ping arrived (builtin transport only): the connection is alive. */
  onPing?(): void;
}

export interface WsConnectOptions {
  /** `ws://` or `wss://` URL. */
  url: string;
  headers: Record<string, string>;
  /** Handshake timeout, ms. */
  timeout: number;
  signal?: AbortSignal | undefined;
  /** Largest message accepted, bytes. */
  maxPayload?: number;
}

/** A WHATWG-style WebSocket class (Node 22+, Bun, Deno, browsers, or the `ws` package). */
export interface WebSocketConstructor {
  new (url: string, protocolsOrOptions?: any): WebSocketLike;
}

/** @internal The parts of a WHATWG WebSocket this SDK uses. */
export interface WebSocketLike {
  readonly readyState: number;
  onopen: ((ev: any) => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
  onerror: ((ev: any) => void) | null;
  onclose: ((ev: { code: number; reason: string; wasClean?: boolean }) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}
