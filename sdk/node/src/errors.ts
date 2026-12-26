import type { Client, ClientRun, Job } from "./types.js";

/** Extra details every {@link RoveError} can carry. */
export interface RoveErrorOptions {
  /** HTTP status of the answer, when there was one. */
  status?: number | undefined;
  /** The API's error code (`error.code`), e.g. `"client_not_found"`. */
  code?: string | undefined;
  /** Seconds to wait before trying again (429: `Retry-After` / `error.retry_after`). */
  retryAfter?: number | undefined;
  /** The request id header of the answer, when the server sent one (`x-request-id`). Rove's API sends none today. */
  requestId?: string | undefined;
  /** HTTP method of the request. */
  method?: string | undefined;
  /** URL of the request (without the API key, which never goes in URLs from this SDK). */
  url?: string | undefined;
  /** The parsed answer body, or its text when it wasn't JSON. */
  body?: unknown;
  /** What caused it (a network error, an abort...). */
  cause?: unknown;
}

/** Base class of every error this SDK throws. */
export class RoveError extends Error {
  /** HTTP status, or `undefined` when no answer came (network errors, timeouts, checks made before sending). */
  readonly status: number | undefined;
  /** The API's error code (`"bad_request"`, `"not_linked"`, ...) or one of this SDK's own (`"timeout"`, `"connection_error"`...). */
  readonly code: string | undefined;
  /** Seconds the server asked to wait (429), when it said. */
  readonly retryAfter: number | undefined;
  /** Request id header of the answer, if any. */
  readonly requestId: string | undefined;
  readonly method: string | undefined;
  readonly url: string | undefined;
  /** The answer body (parsed JSON, or text). */
  readonly body: unknown;

  constructor(message: string, options: RoveErrorOptions = {}) {
    super(message, options.cause === undefined ? undefined : { cause: options.cause });
    this.name = new.target.name;
    this.status = options.status;
    this.code = options.code;
    this.retryAfter = options.retryAfter;
    this.requestId = options.requestId;
    this.method = options.method;
    this.url = options.url;
    this.body = options.body;
  }
}

/** 400 `bad_request`: something in the request is wrong; the message says what. */
export class BadRequestError extends RoveError {}

/**
 * A request this SDK refused to send because the API would reject it (and
 * some routes spend a rate-limit token before they check: POST /clients,
 * POST /webhooks). `status` is undefined; `field` names the bad field.
 */
export class ValidationError extends BadRequestError {
  readonly field: string | undefined;
  constructor(message: string, field?: string) {
    super(message, { code: "invalid_request" });
    this.field = field;
  }
}

/** 401 `unauthorized`: no key, or not a valid one (revoked or mistyped). */
export class AuthenticationError extends RoveError {}

/** 403 `missing_scope`: the key lacks the scope this route needs. */
export class ForbiddenError extends RoveError {
  /** The scope the message names (`read`, `control`, `execute`, `accounts`), when it names one. */
  readonly scope: string | undefined;
  constructor(message: string, options: RoveErrorOptions = {}) {
    super(message, options);
    this.scope = /"(read|control|execute|accounts)"/.exec(message)?.[1];
  }
}

/** 404: `not_found`, `client_not_found`, `account_not_found`, `job_not_found`, `webhook_not_found`. */
export class NotFoundError extends RoveError {}

/** 409: `not_linked`, `session_ended`, `no_clients`, `client_running`, `limit_reached`. */
export class ConflictError extends RoveError {}

/** 409 `not_linked`: no Rove session is linked to the key's Discord account. Sign in on play.rove.wtf with Discord. */
export class NotLinkedError extends ConflictError {}

/**
 * 409 `session_ended`: the linked session ended (nobody used it for a while).
 * Only the first request after the end answers this; later ones get
 * {@link NotLinkedError} until play.rove.wtf links a new session.
 */
export class SessionEndedError extends ConflictError {}

/** 413: the script is over 1 MiB (`too_large`), or the body over 2 MiB. */
export class PayloadTooLargeError extends RoveError {}

/** 422 `rejected`: Rove said no (a client limit, an account that needs signing in again, a sandbox rejoin...). */
export class RejectedError extends RoveError {}

/** 429 `rate_limited`: too fast. `retryAfter` says how many seconds to wait. */
export class RateLimitError extends RoveError {}

/** 5xx: `internal`, `not_available` (501), `disabled` (503: the API is switched off), or a proxy error. */
export class ServerError extends RoveError {}

/** No answer in time (a request), or a wait ran out (a job, a client that never got ready). */
export class TimeoutError extends RoveError {}

/** `jobs.wait` / `execute` gave up while the job was still running. `job` is its last state; `rove.jobs.wait(job.job)` can keep waiting (results are kept 15 minutes). */
export class JobTimeoutError extends TimeoutError {
  readonly job: Job;
  constructor(message: string, job: Job) {
    super(message, { code: "job_timeout" });
    this.job = job;
  }
}

/** The request never got an answer: DNS, refused or reset connections, TLS... */
export class ConnectionError extends RoveError {}

/** `execute(..., { throwOnError: true })`: at least one client's run didn't finish `ok`. */
export class ExecutionError extends RoveError {
  readonly job: Job;
  /** The runs that didn't end `ok` (status `error`, `not_running`, `busy`, `failed`, `ended`, `timeout` or `session_ended`). */
  readonly failures: ClientRun[];
  constructor(job: Job, failures: ClientRun[]) {
    const first = failures[0];
    const what = first
      ? `client ${first.client}: ${first.status}${first.error ? ` (${first.error})` : ""}`
      : "a client failed";
    super(
      failures.length > 1 ? `The run failed on ${failures.length} clients; ${what}` : `The run failed on ${what}`,
      { code: "execution_failed" },
    );
    this.job = job;
    this.failures = failures;
  }
}

/** A client this SDK waited for ended or failed instead (e.g. `waitUntilReady`). */
export class ClientEndedError extends RoveError {
  readonly client: Client;
  constructor(client: Client) {
    super(
      `Client ${client.id} ${client.state === "failed" ? "failed" : "ended"}${client.end_reason ? `: ${client.end_reason}` : ""}`,
      { code: client.state === "failed" ? "client_failed" : "client_ended" },
    );
    this.client = client;
  }
}

/** `verifyWebhook` refused a delivery: missing headers, a wrong signature, an old timestamp or a body that isn't JSON. */
export class WebhookVerificationError extends RoveError {
  constructor(message: string, code: "missing_header" | "invalid_signature" | "timestamp_out_of_range" | "invalid_body" | "invalid_secret") {
    super(message, { code });
  }
}

/** Builds the typed error for an HTTP answer. */
export function errorFromResponse(status: number, body: unknown, options: RoveErrorOptions): RoveError {
  const err = isObject(body) && isObject(body.error) ? body.error : undefined;
  const code = typeof err?.code === "string" ? err.code : undefined;
  let message = typeof err?.message === "string" ? err.message : undefined;
  if (message === undefined) {
    const text = typeof body === "string" ? body.trim() : "";
    message = text ? `HTTP ${status}: ${text.slice(0, 300)}` : `HTTP ${status} ${STATUS_TEXT[status] ?? ""}`.trim();
  }
  let retryAfter = options.retryAfter;
  if (typeof err?.retry_after === "number" && Number.isFinite(err.retry_after)) retryAfter = err.retry_after;
  const opts: RoveErrorOptions = { ...options, status, code: code ?? options.code ?? fallbackCode(status), retryAfter, body };
  switch (status) {
    case 400:
      return new BadRequestError(message, opts);
    case 401:
      return new AuthenticationError(message, opts);
    case 403:
      return new ForbiddenError(message, opts);
    case 404:
      return new NotFoundError(message, opts);
    case 409:
      if (code === "session_ended") return new SessionEndedError(message, opts);
      if (code === "not_linked") return new NotLinkedError(message, opts);
      return new ConflictError(message, opts);
    case 413:
      return new PayloadTooLargeError(message, opts);
    case 422:
      return new RejectedError(message, opts);
    case 429:
      return new RateLimitError(message, opts);
    default:
      if (status >= 500) return new ServerError(message, opts);
      return new RoveError(message, opts);
  }
}

function fallbackCode(status: number): string {
  switch (status) {
    case 400:
      return "bad_request";
    case 401:
      return "unauthorized";
    case 403:
      return "forbidden";
    case 404:
      return "not_found";
    case 405:
      return "method_not_allowed";
    case 409:
      return "conflict";
    case 413:
      return "too_large";
    case 422:
      return "rejected";
    case 429:
      return "rate_limited";
    default:
      return status >= 500 ? "server_error" : `http_${status}`;
  }
}

const STATUS_TEXT: Record<number, string> = {
  400: "Bad Request",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  405: "Method Not Allowed",
  409: "Conflict",
  413: "Payload Too Large",
  422: "Unprocessable Entity",
  429: "Too Many Requests",
  500: "Internal Server Error",
  501: "Not Implemented",
  502: "Bad Gateway",
  503: "Service Unavailable",
  504: "Gateway Timeout",
};

/** @internal */
export function isObject(v: unknown): v is Record<string, any> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}
