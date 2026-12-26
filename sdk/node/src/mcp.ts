// Rove's MCP server (POST <origin>/mcp, JSON-RPC 2.0, stateless): the same
// key, scopes and limits as the API, and 80 tools (Rove AI's: walking with
// pathfinding, reading and clicking the GUI by its text, observing the
// world, private servers...). This is a thin client for calling them from
// code; https://docs.rove.wtf/mcp lists them.
import { RateLimitError, RoveError, errorFromResponse } from "./errors.js";
import type { HttpClient, RequestOptions } from "./http.js";
import { sleep } from "./http.js";

/** A JSON-RPC error from the MCP server (`rpcCode` is the JSON-RPC code, e.g. -32602). */
export class McpError extends RoveError {
  readonly rpcCode: number;
  constructor(message: string, rpcCode: number, data?: unknown) {
    super(message, { code: "mcp_error", body: data });
    this.rpcCode = rpcCode;
  }
}

export interface McpTool {
  name: string;
  title?: string;
  /** Ends with the scope it needs, e.g. "(Needs the \"control\" scope.)". */
  description: string;
  inputSchema: unknown;
  annotations?: Record<string, unknown>;
}

export interface McpToolResult {
  content: Array<{ type: string; text?: string }>;
  /** The answer as data (`{message}` for answers that are only text). */
  structuredContent?: any;
  isError: boolean;
}

export interface CallToolOptions extends RequestOptions {
  /** Throw when the tool answers `isError` (default true). Rate-limited calls are retried first: they did nothing. */
  throwOnError?: boolean | undefined;
}

const PROTOCOL = "2025-06-18";

const CODE_STATUS: Record<string, number> = {
  bad_request: 400,
  unauthorized: 401,
  missing_scope: 403,
  not_found: 404,
  client_not_found: 404,
  account_not_found: 404,
  job_not_found: 404,
  not_linked: 409,
  session_ended: 409,
  no_clients: 409,
  rejected: 422,
  rate_limited: 429,
  disabled: 503,
};

export class McpResource {
  private id = 0;

  /** @internal */
  constructor(
    private readonly http: HttpClient,
    /** The MCP endpoint, e.g. https://api.rove.wtf/mcp. */
    readonly url: string,
  ) {}

  /** Any JSON-RPC method (`initialize`, `ping`, `tools/list`, `tools/call`, `prompts/list`...); resolves with its `result`. */
  async call(method: string, params?: unknown, options: RequestOptions & { idempotent?: boolean | undefined } = {}): Promise<any> {
    const { idempotent, ...req } = options;
    const r = await this.http.request<any>({
      ...req,
      method: "POST",
      path: this.url,
      body: { jsonrpc: "2.0", id: ++this.id, method, ...(params === undefined ? {} : { params }) },
      idempotent: idempotent ?? method !== "tools/call",
      headers: { accept: "application/json, text/event-stream", "mcp-protocol-version": PROTOCOL },
    });
    const msg = r.data;
    if (msg && typeof msg === "object" && msg.error) {
      throw new McpError(String(msg.error.message ?? "MCP error"), Number(msg.error.code ?? 0), msg.error.data);
    }
    return msg?.result;
  }

  /** The tools this key's scopes allow. */
  async listTools(options: RequestOptions = {}): Promise<McpTool[]> {
    const result = await this.call("tools/list", {}, options);
    return Array.isArray(result?.tools) ? result.tools : [];
  }

  /**
   * Calls a tool. Calls that run longer than 45 s come back with a task id
   * (`get_task` polls it). Tool failures throw (typed when the server says
   * which API error it was), unless `throwOnError: false`.
   */
  async callTool(name: string, args: Record<string, unknown> = {}, options: CallToolOptions = {}): Promise<McpToolResult> {
    const { throwOnError = true, ...req } = options;
    const retries = req.maxRetries ?? this.http.config.maxRetries;
    for (let attempt = 0; ; attempt++) {
      const result = (await this.call("tools/call", { name, arguments: args }, req)) as McpToolResult;
      if (!result?.isError) return result;
      const data = result.structuredContent ?? {};
      const message = String(data.error ?? result.content?.find((c) => c.type === "text")?.text ?? `The ${name} tool failed`);
      // A tool the key's scopes don't allow answers in words only; make it the API's 403.
      const code = typeof data.code === "string" ? data.code : /doesn't have the "(read|control|execute|accounts)" scope/.test(message) ? "missing_scope" : undefined;
      const err = code
        ? errorFromResponse(CODE_STATUS[code] ?? 422, { error: { code, message, retry_after: data.retry_after ?? undefined } }, { method: "POST", url: this.url })
        : new RoveError(message, { code: "tool_error", body: result });
      if (err instanceof RateLimitError && attempt < retries) {
        const wait = (err.retryAfter ?? 1) * 1000;
        if (wait <= this.http.config.maxRetryDelay) {
          await sleep(wait, req.signal);
          continue;
        }
      }
      if (!throwOnError) return result;
      throw err;
    }
  }
}
