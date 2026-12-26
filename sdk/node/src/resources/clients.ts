import { ClientEndedError, ConflictError, NotFoundError, TimeoutError, ValidationError } from "../errors.js";
import type { HttpClient, RequestOptions } from "../http.js";
import { abortReason, sleep } from "../http.js";
import type { ClientHandle, WaitOptions } from "../handle.js";
import type { McpResource } from "../mcp.js";
import type { Account, Client, LaunchResult, RejoinResult, StopResult } from "../types.js";
import { clientId, clientSelector, launchBody, type ClientSelector, type LaunchParams } from "../validate.js";

export interface LaunchAndWaitOptions extends RequestOptions {
  /** ms to wait for every new client to be ready (default 180000). */
  timeout?: number | undefined;
  /** ms between checks (default 1000). */
  interval?: number | undefined;
  /** Throw {@link ClientEndedError} when a new client fails or ends instead of getting ready (default true; false gives back those that got ready). */
  throwOnFailure?: boolean | undefined;
}

/** Joining a private server through Rove's MCP `join_game` tool (the REST launch takes no private-server links). */
export interface PrivateServerParams {
  /** The private server link (`https://www.roblox.com/share?code=...&type=Server` or a `privateServerLinkCode` link), at most 400 characters. */
  link: string;
  /** Accounts by label, Roblox user id or Rove account id (default: your first signed-in account). Labels and user ids need the `accounts` scope to look up. */
  accounts?: ReadonlyArray<string | number> | undefined;
  serverMode?: "any" | "same" | "spread" | undefined;
  /** A game name for labels. */
  gameName?: string | undefined;
}

export interface PrivateServerLaunch {
  /** How many clients it starts. */
  expected: number;
  /** The new clients seen so far. */
  clients: Client[];
  /** The tool's answer, e.g. "Launching 1 client. Client id 4. Joining takes 10-60 seconds…". */
  message: string;
}

const ROVE_ID = /^[0-9a-f]{32}$/i;

/** Which of `accounts` a name means, with the server's own rules (label, display name, user name, Rove id or user id; any case; a leading @). */
export function matchAccount(accounts: readonly Account[], name: string | number): Account {
  const want = String(name).trim().replace(/^@+/, "").toLowerCase();
  const hits = accounts.filter(
    (a) =>
      [a.alias, a.display_name, a.user_name, a.id].some((s) => typeof s === "string" && s !== "" && s.toLowerCase() === want) ||
      String(a.user_id) === want,
  );
  if (hits.length === 0) throw new NotFoundError(`You have no account called "${name}"`, { code: "account_not_found" });
  if (hits.length > 1) throw new ValidationError(`More than one account matches "${name}"; use its user id`, "accounts");
  return hits[0]!;
}

/** Clients: list, launch, stop, rejoin, remove, wait. */
export class ClientsResource {
  /** @internal */
  constructor(
    private readonly http: HttpClient,
    private readonly handleOf: (id: number) => ClientHandle,
    private readonly mcp: McpResource,
    private readonly accountsList: (o?: RequestOptions) => Promise<Account[]>,
  ) {}

  /** Every client in the session, in id order (ended ones stay until removed). */
  async list(options: RequestOptions = {}): Promise<Client[]> {
    const r = await this.http.request<{ clients: Client[] }>({ ...options, method: "GET", path: "/clients" });
    return r.data.clients;
  }

  /** One client. Throws {@link NotFoundError} (`client_not_found`) for an id you don't have. */
  async get(id: number, options: RequestOptions = {}): Promise<Client> {
    const r = await this.http.request<{ client: Client }>({ ...options, method: "GET", path: `/clients/${clientId(id)}` });
    return r.data.client;
  }

  /**
   * Launches a game on one or more accounts, or sandboxes. Answers at once
   * (`202`) with the clients seen within about 4 s; joining takes 10-60 s
   * (`launchAndWait` waits for it). One launch every 5 s, bursts of 5.
   *
   * ```ts
   * await rove.clients.launch({ placeId: 1818, account: "Main" });
   * await rove.clients.launch({ placeId: 1818, accounts: ["Main", 123456789], serverMode: "same" });
   * await rove.clients.launch({ sandbox: 2, options: { physics: false } });
   * ```
   */
  async launch(params: LaunchParams, options: RequestOptions = {}): Promise<LaunchResult> {
    const body = launchBody(params);
    const r = await this.http.request<LaunchResult>({ ...options, method: "POST", path: "/clients", body });
    return r.data;
  }

  /** Launches, then waits until every new client is ready; resolves with their handles. */
  async launchAndWait(params: LaunchParams, options: LaunchAndWaitOptions = {}): Promise<ClientHandle[]> {
    const { timeout = 180_000, interval = 1000, throwOnFailure = true, ...req } = options;
    const before = Math.max(0, ...(await this.list(req)).map((c) => c.id));
    const launched = await this.launch(params, req);
    return this.awaitNew(before, launched.expected, { timeout, interval, throwOnFailure, signal: req.signal });
  }

  /**
   * Joins a private server by its link. The REST API takes no private
   * links, so this goes through Rove's MCP `join_game` tool with the same
   * key (scope `control`); it uses your saved launch options.
   */
  async launchPrivateServer(params: PrivateServerParams, options: RequestOptions = {}): Promise<PrivateServerLaunch> {
    if (!params || typeof params.link !== "string" || params.link.trim() === "") throw new ValidationError("Give the private server link as link", "link");
    if (params.link.length > 400) throw new ValidationError("A private server link is at most 400 characters", "link");
    if (params.serverMode !== undefined && !["any", "same", "spread"].includes(params.serverMode)) {
      throw new ValidationError("server_mode is any, same or spread", "serverMode");
    }
    let ids: string[] | undefined;
    if (params.accounts && params.accounts.length) {
      if (params.accounts.length > 20) throw new ValidationError("At most 20 accounts in one launch", "accounts");
      const names = params.accounts.map(String);
      if (names.every((n) => ROVE_ID.test(n))) ids = names.map((n) => n.toLowerCase());
      else {
        const all = await this.accountsList(options);
        ids = [...new Set(names.map((n) => matchAccount(all, n).id))];
      }
    }
    const args: Record<string, unknown> = { private_link: params.link.trim() };
    if (ids) args.account_ids = ids;
    if (params.serverMode) args.server_mode = params.serverMode;
    if (params.gameName) args.game_name = params.gameName.slice(0, 120);
    const result = await this.mcp.callTool("join_game", args, options);
    const message = String(result.structuredContent?.message ?? result.content?.find((c) => c.type === "text")?.text ?? "");
    const expected = Number(/Launching (\d+) client/.exec(message)?.[1] ?? ids?.length ?? 1);
    const found = /Client ids? ([\d, ]+)/.exec(message)?.[1];
    const newIds = found ? found.split(/[,\s]+/).filter(Boolean).map(Number) : [];
    const clients: Client[] = [];
    for (const id of newIds) {
      try {
        clients.push(await this.get(id, options));
      } catch (e) {
        if (!(e instanceof NotFoundError)) throw e;
      }
    }
    return { expected, clients, message };
  }

  /**
   * Stops clients: one id (`POST /clients/:id/stop`), a list, or `"all"`
   * (every client still running). Resolves with the ids being stopped; they
   * show `status: "leaving"` and end within about 6 s. Stopping an ended
   * client is fine (nothing happens; it also cancels a scheduled rejoin).
   * `"all"` with none running throws {@link ConflictError} `no_clients`; see `stopAll`.
   */
  async stop(target: ClientSelector, options: RequestOptions = {}): Promise<number[]> {
    if (typeof target === "number") {
      const r = await this.http.request<StopResult>({ ...options, method: "POST", path: `/clients/${clientId(target)}/stop`, idempotent: true });
      return r.data.stopping;
    }
    const clients = clientSelector(target);
    const r = await this.http.request<StopResult>({
      ...options,
      method: "POST",
      path: "/clients/stop",
      body: { clients },
      idempotent: true,
      // A retried "all" after a first try that got through finds none left running.
      onRetryError: (e) => (clients === "all" && e instanceof ConflictError && e.code === "no_clients" ? { status: 200, data: { stopping: [] } } : undefined),
    });
    return r.data.stopping;
  }

  /** Stops every running client; resolves with `[]` when none was running. */
  async stopAll(options: RequestOptions = {}): Promise<number[]> {
    try {
      return await this.stop("all", options);
    } catch (e) {
      if (e instanceof ConflictError && e.code === "no_clients") return [];
      throw e;
    }
  }

  /**
   * Leaves and joins again with the same account and game, on the same
   * server by default (when its job id is known). A running client is stopped
   * first. Makes a NEW client (`replaces` = the old id, which stays in the
   * list, ended) with your saved launch options. Refused (422) for
   * sandboxes and private-server clients.
   */
  async rejoin(id: number, params: { sameServer?: boolean | undefined } = {}, options: RequestOptions = {}): Promise<RejoinResult> {
    const body: Record<string, unknown> = {};
    if (params.sameServer !== undefined) {
      if (typeof params.sameServer !== "boolean") throw new ValidationError("sameServer is true or false", "sameServer");
      body.same_server = params.sameServer;
    }
    // The server stops a running client first and waits up to 10 s for it: allow 30 s unless told otherwise.
    const r = await this.http.request<RejoinResult>({ ...options, method: "POST", path: `/clients/${clientId(id)}/rejoin`, body, timeout: options.timeout ?? Math.max(this.http.config.timeout, 30_000) });
    return r.data;
  }

  /** Removes an ended client from the list (and its output). Throws {@link ConflictError} `client_running` while it runs or waits to rejoin. */
  async remove(id: number, options: RequestOptions = {}): Promise<void> {
    await this.http.request<void>({
      ...options,
      method: "DELETE",
      path: `/clients/${clientId(id)}`,
      onRetryError: (e) => (e instanceof NotFoundError && e.code === "client_not_found" ? { status: 204, data: undefined } : undefined),
    });
  }

  /** Removes every ended client (not those waiting to rejoin); resolves with their ids. */
  async removeEnded(options: RequestOptions = {}): Promise<number[]> {
    const gone: number[] = [];
    for (const c of await this.list(options)) {
      if (c.ended_at === null || c.rejoin_at !== null) continue;
      try {
        await this.remove(c.id, options);
        gone.push(c.id);
      } catch (e) {
        if (!(e instanceof NotFoundError) && !(e instanceof ConflictError)) throw e;
      }
    }
    return gone;
  }

  /** Waits until a client is `ready`. Throws {@link ClientEndedError} when it ends or fails first (a `rejoining` client is waited for). */
  async waitUntilReady(id: number, options: WaitOptions = {}): Promise<Client> {
    const timeout = options.timeout ?? 120_000;
    const interval = options.interval ?? 1000;
    const end = Date.now() + timeout;
    for (;;) {
      if (options.signal?.aborted) throw abortReason(options.signal);
      const c = await this.get(id, options.signal ? { signal: options.signal } : {});
      if (c.state === "ready") return c;
      if (c.state === "ended" || c.state === "failed") throw new ClientEndedError(c);
      if (Date.now() + interval > end) throw new TimeoutError(`Client ${id} wasn't ready within ${timeout} ms (it is ${c.state}, ${c.status})`, { code: "timeout" });
      await sleep(interval, options.signal);
    }
  }

  /** A handle for one client (no request): `rove.clients.handle(3).jump()`. Same as `rove.client(3)`. */
  handle(id: number): ClientHandle {
    return this.handleOf(id);
  }

  private async awaitNew(
    before: number,
    expected: number,
    o: { timeout: number; interval: number; throwOnFailure: boolean; signal: AbortSignal | undefined },
  ): Promise<ClientHandle[]> {
    const end = Date.now() + o.timeout;
    for (;;) {
      if (o.signal?.aborted) throw abortReason(o.signal);
      const fresh = (await this.list(o.signal ? { signal: o.signal } : {})).filter((c) => c.id > before).slice(0, Math.max(1, expected));
      const failed = fresh.filter((c) => c.state === "failed" || c.state === "ended");
      if (failed.length && o.throwOnFailure) throw new ClientEndedError(failed[0]!);
      const ready = fresh.filter((c) => c.state === "ready");
      if (fresh.length >= expected && ready.length + failed.length === fresh.length) {
        if (ready.length === 0) throw new ClientEndedError(failed[0]!);
        return ready.map((c) => this.handleOf(c.id));
      }
      if (Date.now() + o.interval > end) {
        if (!o.throwOnFailure && ready.length) return ready.map((c) => this.handleOf(c.id));
        throw new TimeoutError(`${ready.length} of ${expected} new clients were ready after ${o.timeout} ms`, { code: "timeout" });
      }
      await sleep(o.interval, o.signal);
    }
  }
}

