import {
  ConnectionError,
  RoveError,
  RateLimitError,
  ServerError,
  TimeoutError,
  ValidationError,
  errorFromResponse,
} from "./errors.js";
import { VERSION } from "./version.js";

/** The `fetch` this SDK calls (the global one unless you pass your own). */
export type FetchLike = (input: string, init: FetchInit) => Promise<FetchResponse>;

/** What the SDK passes to `fetch`. */
export interface FetchInit {
  method: string;
  headers: Record<string, string>;
  body?: string;
  signal?: AbortSignal;
}

/** The parts of a fetch `Response` the SDK reads. */
export interface FetchResponse {
  status: number;
  ok: boolean;
  headers: { get(name: string): string | null };
  text(): Promise<string>;
}

/** Options every method takes as its last argument. */
export interface RequestOptions {
  /** Cancels the request (and any waiting the method does). */
  signal?: AbortSignal | undefined;
  /** Milliseconds to wait for each HTTP answer (default: the client's `timeout`). */
  timeout?: number | undefined;
  /** Overrides the client's `maxRetries` for this call. */
  maxRetries?: number | undefined;
}

/** @internal */
export interface RequestSpec extends RequestOptions {
  method: "GET" | "POST" | "DELETE" | "HEAD";
  path: string;
  query?: Record<string, string | number | boolean | null | undefined>;
  body?: unknown;
  /**
   * Safe to send twice: retried after a timeout, a reset connection or a 5xx.
   * Default: true for GET, HEAD and DELETE, false for POST. Whatever it says,
   * 429 answers and connections that never opened are retried, because the
   * server did nothing with those.
   */
  idempotent?: boolean;
  /** Send the key (default true). */
  auth?: boolean;
  /** Extra request headers. */
  headers?: Record<string, string>;
  /**
   * A retried request whose earlier attempt may have reached the server can
   * see the result of that attempt (a 404 for a DELETE that worked). Returns
   * the value to resolve with instead of throwing, or undefined.
   */
  onRetryError?: (err: RoveError) => { status: number; data: unknown } | undefined;
}

/** @internal */
export interface ApiResponse<T> {
  status: number;
  data: T;
  headers: { get(name: string): string | null };
}

/** @internal The client's settings. The API key is not one of them: it is kept where `console.log` and `JSON.stringify` can't see it. */
export interface HttpConfig {
  baseUrl: string;
  timeout: number;
  maxRetries: number;
  maxRetryDelay: number;
  userAgent: string;
  fetch: FetchLike;
}

/** Connection error codes that mean the request never left (safe to retry anything). */
const NOT_SENT = new Set([
  "ECONNREFUSED",
  "ENOTFOUND",
  "EAI_AGAIN",
  "EAI_NODATA",
  "UND_ERR_CONNECT_TIMEOUT",
  "EHOSTUNREACH",
  "ENETUNREACH",
  "EHOSTDOWN",
  "ENETDOWN",
  "EADDRNOTAVAIL",
]);

/** TLS failures: retrying won't help. */
const PERMANENT = new Set([
  "CERT_HAS_EXPIRED",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "ERR_INVALID_URL",
]);

/** @internal The User-Agent this SDK sends. */
export function defaultUserAgent(suffix?: string): string {
  const g = globalThis as any;
  let runtime = "unknown";
  if (typeof g.Bun?.version === "string") runtime = `bun/${g.Bun.version}`;
  else if (typeof g.Deno?.version?.deno === "string") runtime = `deno/${g.Deno.version.deno}`;
  else if (typeof g.process?.versions?.node === "string") runtime = `node/${g.process.versions.node}`;
  const platform = typeof g.process?.platform === "string" ? `; ${g.process.platform}` : "";
  return `rove-sdk-node/${VERSION} (${runtime}${platform})${suffix ? " " + suffix : ""}`;
}

/**
 * @internal The longest delay a timer takes (about 24.8 days). Node runs a
 * timer set for longer, or for Infinity, after 1 ms instead.
 */
export const MAX_DELAY = 2_147_483_647;

/**
 * @internal A timeout in ms as a timer can take it, or undefined for no
 * timeout: 0, a negative number, NaN, Infinity and anything past
 * {@link MAX_DELAY} all mean "never".
 */
export function timeoutMs(ms: number | undefined): number | undefined {
  return typeof ms === "number" && ms > 0 && ms < MAX_DELAY ? ms : undefined;
}

/** @internal */
export function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(abortReason(signal));
    const t = setTimeout(done, ms > 0 ? Math.min(ms, MAX_DELAY) : 0);
    function done() {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }
    function onAbort() {
      clearTimeout(t);
      reject(abortReason(signal!));
    }
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** @internal */
export function abortReason(signal: AbortSignal): unknown {
  if (signal.reason !== undefined) return signal.reason;
  const e = new Error("This operation was aborted");
  e.name = "AbortError";
  return e;
}

/** @internal Exponential backoff with jitter: about base * 2^attempt, capped. */
export function backoff(attempt: number, base = 500, cap = 8000): number {
  const d = Math.min(cap, base * 2 ** attempt);
  return d / 2 + Math.random() * (d / 2);
}

/** @internal Seconds from a Retry-After header (seconds or an HTTP date). */
export function parseRetryAfter(value: string | null | undefined): number | undefined {
  if (!value) return undefined;
  const n = Number(value.trim());
  if (Number.isFinite(n) && n >= 0) return n;
  const at = Date.parse(value);
  if (Number.isFinite(at)) return Math.max(0, Math.ceil((at - Date.now()) / 1000));
  return undefined;
}

function errorCodes(e: unknown, seen = new Set<unknown>()): string[] {
  if (!e || typeof e !== "object" || seen.has(e)) return [];
  seen.add(e);
  const out: string[] = [];
  const any = e as any;
  if (typeof any.code === "string") out.push(any.code);
  if (Array.isArray(any.errors)) for (const x of any.errors) out.push(...errorCodes(x, seen));
  if (any.cause) out.push(...errorCodes(any.cause, seen));
  return out;
}

/** @internal A string holds a lone UTF-16 surrogate (half of an emoji, say): it has no UTF-8 form, and the server refuses the whole body. */
const LONE_SURROGATE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;

/** @internal The path (e.g. `source`, `accounts[1]`) of the first string in `v` with a lone surrogate. */
export function loneSurrogateAt(v: unknown, path = "body", depth = 0): string | undefined {
  if (typeof v === "string") return LONE_SURROGATE.test(v) ? path : undefined;
  if (!v || typeof v !== "object" || depth > 20) return undefined;
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) {
      const hit = loneSurrogateAt(v[i], `${path}[${i}]`, depth + 1);
      if (hit) return hit;
    }
    return undefined;
  }
  for (const [k, x] of Object.entries(v)) {
    const hit = loneSurrogateAt(x, path === "body" ? k : `${path}.${k}`, depth + 1);
    if (hit) return hit;
  }
  return undefined;
}

/** @internal */
export class HttpClient {
  readonly #apiKey: string | undefined;

  constructor(
    readonly config: HttpConfig,
    apiKey?: string,
  ) {
    this.#apiKey = apiKey;
  }

  /** @internal The key, for the event stream's handshake. */
  apiKey(): string {
    if (!this.#apiKey) {
      throw new RoveError("No API key: pass { apiKey } or set ROVE_API_KEY (make one on play.rove.wtf: Settings, API keys)", { code: "missing_api_key" });
    }
    return this.#apiKey;
  }

  url(path: string, query?: RequestSpec["query"]): string {
    let url = /^https?:\/\//i.test(path) ? path : this.config.baseUrl + path;
    if (query) {
      const q = new URLSearchParams();
      for (const [k, v] of Object.entries(query)) {
        if (v === undefined || v === null) continue;
        q.set(k, String(v));
      }
      const s = q.toString();
      if (s) url += "?" + s;
    }
    return url;
  }

  headers(auth: boolean, hasBody: boolean): Record<string, string> {
    const h: Record<string, string> = { accept: "application/json", "user-agent": this.config.userAgent };
    if (hasBody) h["content-type"] = "application/json";
    if (auth) h.authorization = `Bearer ${this.apiKey()}`;
    return h;
  }

  async request<T>(spec: RequestSpec): Promise<ApiResponse<T>> {
    const method = spec.method;
    const idempotent = spec.idempotent ?? method !== "POST";
    const maxRetries = Math.max(0, spec.maxRetries ?? this.config.maxRetries);
    const url = this.url(spec.path, spec.query);
    const hasBody = spec.body !== undefined;
    const headers = { ...this.headers(spec.auth !== false, hasBody), ...spec.headers };
    if (hasBody) {
      // JSON.stringify writes a lone surrogate as an escape the server's JSON parser refuses ("isn't valid JSON").
      const bad = loneSurrogateAt(spec.body);
      if (bad) throw new ValidationError(`${bad} holds a lone UTF-16 surrogate (half of an emoji or another character), which isn't valid Unicode and can't be sent`, bad);
    }
    const body = hasBody ? JSON.stringify(spec.body) : undefined;
    const timeout = spec.timeout ?? this.config.timeout;
    const where = { method, url };

    for (let attempt = 0; ; attempt++) {
      if (spec.signal?.aborted) throw abortReason(spec.signal);
      const ctrl = new AbortController();
      let timedOut = false;
      const ms = timeoutMs(timeout);
      const timer = ms !== undefined
        ? setTimeout(() => {
            timedOut = true;
            ctrl.abort();
          }, ms)
        : undefined;
      const onAbort = () => ctrl.abort(spec.signal?.reason);
      spec.signal?.addEventListener("abort", onAbort, { once: true });
      let failure: RoveError | undefined;
      let maybeSent = true;
      try {
        let res: FetchResponse;
        try {
          const init: FetchInit = { method, headers, signal: ctrl.signal };
          if (body !== undefined) init.body = body;
          res = await this.config.fetch(url, init);
        } catch (e) {
          if (spec.signal?.aborted) throw abortReason(spec.signal);
          if (timedOut) {
            failure = new TimeoutError(`No answer from ${method} ${spec.path} within ${timeout} ms`, { ...where, code: "timeout", cause: e });
          } else {
            const codes = errorCodes(e);
            maybeSent = !codes.some((c) => NOT_SENT.has(c));
            const permanent = codes.some((c) => PERMANENT.has(c));
            const err = new ConnectionError(
              `Couldn't reach ${this.config.baseUrl} (${codes[0] ?? (e as Error)?.message ?? "network error"})`,
              { ...where, code: "connection_error", cause: e },
            );
            if (permanent) throw err;
            failure = err;
          }
          throw failure;
        }
        let text: string;
        try {
          text = await res.text();
        } catch (e) {
          if (spec.signal?.aborted) throw abortReason(spec.signal);
          failure = timedOut
            ? new TimeoutError(`The answer to ${method} ${spec.path} didn't finish within ${timeout} ms`, { ...where, status: res.status, code: "timeout", cause: e })
            : new ConnectionError(`The connection broke while reading the answer to ${method} ${spec.path}`, { ...where, status: res.status, code: "connection_error", cause: e });
          throw failure;
        }
        const parsed = parseBody(text, res.headers.get("content-type"));
        const requestId = res.headers.get("x-request-id") ?? undefined;
        if (res.ok) {
          if (typeof parsed === "string") {
            // Every success from the API is JSON (or empty, for 204): this answer came from something else.
            throw new RoveError(
              `${method} ${spec.path} answered ${res.status} with something that isn't JSON (${JSON.stringify(parsed.slice(0, 80))}): is the base URL (${this.config.baseUrl}) Rove's API?`,
              { ...where, status: res.status, code: "invalid_response", body: parsed, requestId },
            );
          }
          return { status: res.status, data: parsed as T, headers: res.headers };
        }
        const err = errorFromResponse(res.status, parsed, {
          ...where,
          requestId,
          retryAfter: parseRetryAfter(res.headers.get("retry-after")),
        });
        if (attempt > 0 && spec.onRetryError) {
          const instead = spec.onRetryError(err);
          if (instead) return { status: instead.status, data: instead.data as T, headers: res.headers };
        }
        failure = err;
        maybeSent = !(err instanceof RateLimitError || (err instanceof ServerError && err.code === "disabled"));
        throw err;
      } catch (e) {
        if (e !== failure || !failure) throw e;
        const retryable =
          attempt < maxRetries &&
          (failure instanceof RateLimitError ||
            (failure instanceof ServerError && failure.code !== "not_available" && (idempotent || !maybeSent)) ||
            ((failure instanceof ConnectionError || failure instanceof TimeoutError) && (idempotent || !maybeSent)));
        if (!retryable) throw failure;
        let delay = backoff(attempt);
        if (failure.retryAfter !== undefined) {
          const wait = failure.retryAfter * 1000;
          if (wait > this.config.maxRetryDelay) throw failure;
          delay = Math.max(wait, 50);
        }
        await sleep(delay, spec.signal);
      } finally {
        if (timer) clearTimeout(timer);
        spec.signal?.removeEventListener("abort", onAbort);
      }
    }
  }
}

function parseBody(text: string, contentType: string | null): unknown {
  if (!text) return undefined;
  const looksJson = /json/i.test(contentType ?? "") || /^\s*[[{]/.test(text);
  if (!looksJson) return text;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}
