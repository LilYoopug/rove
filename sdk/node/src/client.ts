import { RoveError } from "./errors.js";
import { EventStream, type EventStreamOptions, type WebSocketOption } from "./events.js";
import { ClientHandle } from "./handle.js";
import { HttpClient, defaultUserAgent, type FetchLike, type RequestOptions } from "./http.js";
import { McpResource } from "./mcp.js";
import { AccountsResource } from "./resources/accounts.js";
import { ClientsResource } from "./resources/clients.js";
import { JobsResource, execute, type ExecuteOptions } from "./resources/jobs.js";
import { LogsResource } from "./resources/logs.js";
import { WebhooksResource } from "./resources/webhooks.js";
import type { ApiIndex, Job, Status } from "./types.js";
import { DEFAULT_BASE_URL } from "./version.js";

export interface RoveOptions {
  /** Your API key (`rove_...`). Default: the `ROVE_API_KEY` environment variable, then `ROVE_KEY`. */
  apiKey?: string | undefined;
  /** Default: `ROVE_API_URL`, then `ROVE_BASE_URL`, then https://api.rove.wtf/api/v1. A bare origin gets `/api/v1` added. */
  baseUrl?: string | undefined;
  /** ms to wait for each HTTP answer (default 30000). Waiting calls (`execute`) allow for their own wait on top. */
  timeout?: number | undefined;
  /** Retries after a 429, a connection that failed, or a 5xx/timeout on a request that is safe to repeat (default 2). */
  maxRetries?: number | undefined;
  /** Longest Retry-After this SDK waits out by itself, ms (default 60000); longer ones throw {@link RateLimitError} at once. */
  maxRetryDelay?: number | undefined;
  /** Added after `rove-sdk-node/1.0.0 (...)` in the User-Agent, e.g. `"my-bot/2.1"`. */
  userAgent?: string | undefined;
  /** A fetch to use instead of the global one. */
  fetch?: FetchLike | undefined;
  /** Default WebSocket for event streams (see {@link EventStreamOptions.webSocket}). */
  webSocket?: WebSocketOption | undefined;
}

function env(name: string): string | undefined {
  try {
    const v = (globalThis as any).process?.env?.[name];
    return typeof v === "string" && v.trim() !== "" ? v.trim() : undefined;
  } catch {
    return undefined; // Deno without --allow-env
  }
}

/** @internal */
export function normalizeBaseUrl(url: string): string {
  let u: URL;
  try {
    u = new URL(url.trim());
  } catch {
    throw new RoveError(`baseUrl isn't a URL: ${url}`, { code: "invalid_request" });
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") throw new RoveError("baseUrl is an http(s) URL", { code: "invalid_request" });
  let path = u.pathname.replace(/\/+$/, "");
  if (path === "") path = "/api/v1";
  return `${u.protocol}//${u.host}${path}`;
}

/**
 * The Rove API client.
 *
 * ```ts
 * import { Rove } from "rove-sdk";
 * const rove = new Rove();                    // ROVE_API_KEY from the environment
 * const [bot] = await rove.clients.launchAndWait({ placeId: 1818, account: "Main" });
 * console.log(await bot.eval("return game.PlaceId"));
 * await bot.move("forward", 2000);
 * await bot.jump();
 * ```
 */
export class Rove {
  readonly clients: ClientsResource;
  readonly jobs: JobsResource;
  readonly logs: LogsResource;
  readonly accounts: AccountsResource;
  readonly webhooks: WebhooksResource;
  readonly events: EventsResource;
  /** Rove's MCP server with the same key: 80 more tools (see https://docs.rove.wtf/mcp). */
  readonly mcp: McpResource;
  /** The API base URL in use. */
  readonly baseUrl: string;
  /** @internal */
  readonly http: HttpClient;

  constructor(options: RoveOptions = {}) {
    const apiKey = (options.apiKey ?? env("ROVE_API_KEY") ?? env("ROVE_KEY"))?.trim();
    if (!apiKey) {
      throw new RoveError("No API key: pass new Rove({ apiKey }) or set ROVE_API_KEY (make one on play.rove.wtf: Settings, API keys)", { code: "missing_api_key" });
    }
    // A key is visible ASCII. Anything else (a line break, a space, a curly quote or a
    // zero-width character picked up when copying it) can't go in a header, and fetch's
    // error for that would quote the whole header, key and all, into the error message.
    if (!/^[\x21-\x7e]+$/.test(apiKey)) {
      throw new RoveError(
        "The API key has a character no Rove API key has (a space, a line break, or a non-ASCII character picked up when copying it): copy it again from play.rove.wtf (Settings, API keys)",
        { code: "invalid_api_key" },
      );
    }
    const fetchImpl = options.fetch ?? ((globalThis as any).fetch as FetchLike | undefined);
    if (typeof fetchImpl !== "function") throw new RoveError("This runtime has no fetch; pass { fetch }", { code: "invalid_request" });
    this.baseUrl = normalizeBaseUrl(options.baseUrl ?? env("ROVE_API_URL") ?? env("ROVE_BASE_URL") ?? DEFAULT_BASE_URL);
    this.http = new HttpClient(
      {
        baseUrl: this.baseUrl,
        timeout: options.timeout ?? 30_000,
        maxRetries: options.maxRetries ?? 2,
        maxRetryDelay: options.maxRetryDelay ?? 60_000,
        userAgent: defaultUserAgent(options.userAgent),
        fetch: options.fetch ?? ((input, init) => (fetchImpl as FetchLike)(input, init)),
      },
      apiKey,
    );
    this.mcp = new McpResource(this.http, this.baseUrl.replace(/\/api\/v1$/, "") + "/mcp");
    this.accounts = new AccountsResource(this.http);
    this.clients = new ClientsResource(this.http, (id) => new ClientHandle(this, id), this.mcp, (o) => this.accounts.list(o));
    this.jobs = new JobsResource(this.http);
    this.logs = new LogsResource(this.http);
    this.webhooks = new WebhooksResource(this.http);
    this.events = new EventsResource(this, options.webSocket);
  }

  /** `GET /status`: your key, your Discord account, your session and the server's load. Never 409: an unreachable session shows `{linked: false, active: false}`. */
  async status(options: RequestOptions = {}): Promise<Status> {
    const r = await this.http.request<Status>({ ...options, method: "GET", path: "/status" });
    return r.data;
  }

  /** `GET /api/v1` (no key needed): the API's name, version and docs link. */
  async index(options: RequestOptions = {}): Promise<ApiIndex> {
    const r = await this.http.request<ApiIndex>({ ...options, method: "GET", path: "", auth: false });
    return r.data;
  }

  /**
   * Runs Luau in your clients (scope `execute`) and, by default, waits for
   * every result. Each client's part has a `status` (`ok`, `error`,
   * `not_running`...), its returned `values` (`{type, value}`, at most 20),
   * the `error`, and what it printed (`output`).
   *
   * ```ts
   * const job = await rove.execute("return game.PlaceId", { clients: [3] });
   * const job2 = await rove.execute(src, { clients: "all", timeout: 120_000, throwOnError: true });
   * ```
   */
  execute(source: string, options: ExecuteOptions = {}): Promise<Job> {
    return execute(this.http, this.jobs, source, options);
  }

  /** A handle for one client, with its own methods and the input helpers. No request is made. */
  client(id: number): ClientHandle {
    return new ClientHandle(this, id);
  }
}

/** The event stream (`GET /events`, scope `read`). */
export class EventsResource {
  /** @internal */
  constructor(
    private readonly rove: Rove,
    private readonly webSocket: WebSocketOption | undefined,
  ) {}

  /**
   * Opens the event stream. It connects in the background and reconnects by
   * itself; `await stream.ready` for the first `hello`. At most 3 sockets per
   * person. An open stream keeps your session alive.
   */
  connect(options: EventStreamOptions = {}): EventStream {
    const rove = this.rove;
    return new EventStream(
      {
        baseUrl: rove.baseUrl,
        apiKey: () => rove.http.apiKey(),
        userAgent: rove.http.config.userAgent,
        logs: (q) => rove.logs.list({ ...(q.client !== undefined ? { client: q.client } : {}), after: q.after, limit: q.limit }),
      },
      { ...(this.webSocket ? { webSocket: this.webSocket } : {}), ...options },
    );
  }
}
