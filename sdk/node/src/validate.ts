// Checks made before sending, with the server's own rules and wording. Some
// routes take a rate-limit token before they validate (POST /clients takes a
// launch token, POST /webhooks a webhook token), so a request the server
// would refuse anyway is better refused here.
import { PayloadTooLargeError, ValidationError } from "./errors.js";

/** Which clients a call acts on: `"all"` (the running ones), one id, or a list of 1-50 ids. */
export type ClientSelector = "all" | number | readonly number[];

const JOB_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

/** @internal */
export function isClientId(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= 0xffffffff;
}

/** @internal */
export function clientId(v: unknown, field = "id"): number {
  if (!isClientId(v)) throw new ValidationError(`A client id is a number, like 3 (${field})`, field);
  return v;
}

/** @internal The API's form of a {@link ClientSelector}. */
export function clientSelector(v: unknown, field = "clients"): "all" | number | number[] {
  if (v === "all") return "all";
  if (isClientId(v)) return v;
  if (Array.isArray(v)) {
    if (v.length === 0 || v.length > 50) throw new ValidationError(`Say which clients: ${field}: [1, 2] or "all" (1 to 50 ids)`, field);
    if (!v.every(isClientId)) throw new ValidationError(`${field} is a list of client ids, or "all"`, field);
    return [...v];
  }
  throw new ValidationError(`Say which clients: ${field}: [1, 2] or "all"`, field);
}

/** @internal */
export function jobIdOk(v: string): boolean {
  return JOB_ID.test(v);
}

/** Launch options; anything left out comes from your saved launch settings in Rove. */
export interface LaunchClientOptions {
  /** Minutes before the client stops (1-60). Checked even when `endless` is set. */
  minutes?: number | undefined;
  /** No timer (the worker gets 30 days). Saved default: true, also for sandboxes. */
  endless?: boolean | undefined;
  /** Rejoin after an unplanned disconnect (at most 3 in 10 minutes). Always off for sandboxes. */
  autoRejoin?: boolean | undefined;
  /** Run physics. Saved default: true, also for sandboxes. */
  physics?: boolean | undefined;
  /** Lightweight mode. */
  lightweight?: boolean | undefined;
  /** Luau memory limit in MiB (8-512, saved default 64). */
  luaMemoryMib?: number | undefined;
}

/** What to launch: a game on one or more of your accounts, or sandboxes. */
export interface LaunchParams {
  /** The game (required unless `sandbox`). */
  placeId?: number | undefined;
  /** One account: its label in Rove (alias, display name or user name, any case, a leading @ is fine), Roblox user id, or Rove account id. */
  account?: string | number | undefined;
  /** Several accounts (at most 20), named like `account`. */
  accounts?: ReadonlyArray<string | number> | undefined;
  /** A server id (8-4-4-4-12 hex) to join that server. */
  jobId?: string | undefined;
  /** `any` (default), `same` (everyone on one server) or `spread` (a different server each). */
  serverMode?: "any" | "same" | "spread" | undefined;
  /** `true` or a count (1-8; at most your free room, 3 per session in production): local Luau sandboxes, no game, no account. */
  sandbox?: boolean | number | undefined;
  options?: LaunchClientOptions | undefined;
  /** Seconds between accounts (the server clamps to 60; saved default 6). Ignored for sandboxes. */
  staggerSeconds?: number | undefined;
}

/** @internal The body of POST /clients. */
export function launchBody(p: LaunchParams): Record<string, unknown> {
  if (!p || typeof p !== "object") throw new ValidationError("Say what to launch: { placeId, account } or { sandbox: true }");
  const body: Record<string, unknown> = {};
  let sandbox = 0;
  if (p.sandbox === true) sandbox = 1;
  else if (typeof p.sandbox === "number") {
    if (!Number.isInteger(p.sandbox) || p.sandbox < 1 || p.sandbox > 8) {
      throw new ValidationError("sandbox is true or a count from 1 to 8", "sandbox");
    }
    sandbox = p.sandbox;
  } else if (p.sandbox !== undefined && p.sandbox !== false && p.sandbox !== null) {
    throw new ValidationError("sandbox is true or a count", "sandbox");
  }
  if (p.account !== undefined && p.accounts !== undefined) {
    throw new ValidationError('Name the account with "account" (one) or "accounts" (a list), not both', "accounts");
  }
  let names: string[] = [];
  if (p.account !== undefined) {
    if (typeof p.account !== "string" && !(typeof p.account === "number" && Number.isSafeInteger(p.account))) {
      throw new ValidationError("account is a label, a Roblox user id or a Rove account id", "account");
    }
    names = [String(p.account)];
  } else if (p.accounts !== undefined) {
    if (!Array.isArray(p.accounts)) throw new ValidationError("accounts is a list of labels or user ids", "accounts");
    for (const a of p.accounts) {
      if (typeof a !== "string" && !(typeof a === "number" && Number.isSafeInteger(a))) {
        throw new ValidationError("accounts is a list of labels or user ids", "accounts");
      }
    }
    names = p.accounts.map(String);
  }
  names = names.filter((n) => n.trim() !== "");
  if (names.length > 20) throw new ValidationError("At most 20 accounts in one launch", "accounts");
  if (p.jobId !== undefined && (typeof p.jobId !== "string" || !jobIdOk(p.jobId))) {
    throw new ValidationError("job_id is a server id: 8-4-4-4-12 hexadecimal digits", "jobId");
  }
  if (p.serverMode !== undefined && !["any", "same", "spread"].includes(p.serverMode)) {
    throw new ValidationError("server_mode is any, same or spread", "serverMode");
  }
  if (p.options !== undefined) body.options = optionsBody(p.options);
  if (sandbox > 0) {
    if (p.placeId !== undefined || names.length > 0 || p.jobId !== undefined) {
      throw new ValidationError("A sandbox runs no game and no account; leave out placeId and account", "sandbox");
    }
    body.sandbox = p.sandbox === true ? true : sandbox;
    return body;
  }
  if (typeof p.placeId !== "number" || !Number.isSafeInteger(p.placeId) || p.placeId < 1) {
    throw new ValidationError("Say which game: placeId (or sandbox: true)", "placeId");
  }
  if (names.length === 0) throw new ValidationError('Say which account: account: "<label or user id>"', "account");
  body.place_id = p.placeId;
  if (p.account !== undefined) body.account = typeof p.account === "number" ? p.account : names[0];
  else body.accounts = p.accounts!.filter((a) => String(a).trim() !== "");
  if (p.jobId !== undefined) body.job_id = p.jobId;
  if (p.serverMode !== undefined) body.server_mode = p.serverMode;
  if (p.staggerSeconds !== undefined) {
    if (!Number.isInteger(p.staggerSeconds) || p.staggerSeconds < 0) {
      throw new ValidationError("staggerSeconds is a whole number of seconds (0-60)", "staggerSeconds");
    }
    body.stagger_seconds = p.staggerSeconds;
  }
  return body;
}

function optionsBody(o: LaunchClientOptions): Record<string, unknown> {
  if (!o || typeof o !== "object") throw new ValidationError("options is an object", "options");
  const out: Record<string, unknown> = {};
  for (const [k, api] of [
    ["endless", "endless"],
    ["autoRejoin", "auto_rejoin"],
    ["physics", "physics"],
    ["lightweight", "lightweight"],
  ] as const) {
    const v = o[k];
    if (v === undefined) continue;
    if (typeof v !== "boolean") throw new ValidationError(`options.${k} is true or false`, `options.${k}`);
    out[api] = v;
  }
  if (o.minutes !== undefined) {
    if (!Number.isInteger(o.minutes) || o.minutes < 1 || o.minutes > 60) {
      throw new ValidationError("options.minutes is 1 to 60 (or set options.endless)", "options.minutes");
    }
    out.minutes = o.minutes;
  }
  if (o.luaMemoryMib !== undefined) {
    if (!Number.isInteger(o.luaMemoryMib) || o.luaMemoryMib < 8 || o.luaMemoryMib > 512) {
      throw new ValidationError("options.lua_memory_mib is 8 to 512", "options.luaMemoryMib");
    }
    out.lua_memory_mib = o.luaMemoryMib;
  }
  return out;
}

const MIB = 1024 * 1024;
/**
 * Bytes Rove's API adds around a script when it sends a run to a client: the
 * console label line, `local JOB, SOURCE = "<job id>", "<the script>"` and
 * its own result-reporting Luau (about 1.8 KB as of API version 1). Rounded
 * down: the server has the last word.
 */
const RUN_FRAMING = 1800;

/** @internal UTF-8 length of a string. */
export function utf8Length(s: string): number {
  return new TextEncoder().encode(s).length;
}

/**
 * @internal How big a run of `source` is as Rove sends it to a client, which
 * must stay within 1 MiB: the script goes in a Luau string literal (`\`, `"`,
 * line breaks and tabs take two bytes, other control characters four), after
 * a label made of its first non-empty line (60 characters at most).
 */
export function runSize(source: string): number {
  let first = "";
  for (let start = 0; start <= source.length; ) {
    let end = source.indexOf("\n", start);
    if (end < 0) end = source.length;
    first = source.slice(start, end).trim();
    if (first !== "") break;
    start = end + 1;
  }
  let label = "";
  let n = 0;
  for (const ch of first) {
    if (n === 60) break;
    if (/[\u0000-\u001f\u007f-\u009f]/.test(ch)) continue;
    label += ch;
    n++;
  }
  const twice = source.match(/[\\"\n\r\t]/g)?.length ?? 0;
  const control = source.match(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g)?.length ?? 0;
  return RUN_FRAMING + utf8Length(label) + utf8Length(source) + 2 + twice + 3 * control;
}

/** @internal */
export function scriptSource(source: unknown): string {
  if (typeof source !== "string") throw new ValidationError('Send the Luau to run as "source"', "source");
  if (source.trim() === "") throw new ValidationError("The script is empty", "source");
  const bytes = utf8Length(source);
  if (bytes > MIB) {
    throw new PayloadTooLargeError(`Scripts are limited to 1 MiB; this one is ${bytes} bytes`, { code: "too_large" });
  }
  const size = runSize(source);
  if (size > MIB) {
    throw new PayloadTooLargeError(
      `Scripts are limited to 1 MiB as Rove sends them, and this one comes to about ${size} bytes: Rove puts it in a Luau string ` +
        `(each \\, ", line break and tab takes two bytes, other control characters four) and adds about 1.8 KB of its own`,
      { code: "too_large" },
    );
  }
  return source;
}

/** What a new webhook sends where. */
export interface WebhookParams {
  /** An https address (public IPs only in production), at most 2000 bytes. */
  url: string;
  /** Which events: `client`, `job` (default both). */
  events?: ReadonlyArray<"client" | "job"> | undefined;
  /** Only these clients (default: every client). */
  clients?: readonly number[] | undefined;
  /** 16-256 bytes (UTF-8), no control characters. Leave it out and Rove makes one (returned once as `secret`). */
  secret?: string | undefined;
}

/** @internal The body of POST /webhooks. */
export function webhookBody(p: WebhookParams): Record<string, unknown> {
  if (!p || typeof p !== "object") throw new ValidationError('Send the address as "url"', "url");
  if (typeof p.url !== "string" || p.url.trim() === "") throw new ValidationError('Send the address as "url"', "url");
  if (utf8Length(p.url) > 2000) throw new ValidationError("That address is too long (at most 2000 bytes)", "url");
  try {
    new URL(p.url);
  } catch {
    throw new ValidationError("That isn't a web address", "url");
  }
  const body: Record<string, unknown> = { url: p.url };
  if (p.events !== undefined) {
    if (!Array.isArray(p.events)) throw new ValidationError('events is a list, like ["client", "job"]', "events");
    if (p.events.length === 0) throw new ValidationError("Pick at least one event", "events");
    for (const e of p.events) {
      if (e !== "client" && e !== "job") {
        throw new ValidationError(`There is no webhook event ${String(e)}; events are client, job (output is on the event socket only)`, "events");
      }
    }
    body.events = [...p.events];
  }
  if (p.clients !== undefined) {
    if (!Array.isArray(p.clients) || !p.clients.every(isClientId)) throw new ValidationError("clients is a list of client ids", "clients");
    body.clients = [...p.clients];
  }
  if (p.secret !== undefined) {
    if (typeof p.secret !== "string") throw new ValidationError("secret is a string of 16 to 256 characters", "secret");
    // The server counts UTF-8 bytes: "é" is two.
    const n = utf8Length(p.secret);
    if (n < 16 || n > 256 || CONTROL.test(p.secret)) throw new ValidationError("secret is 16 to 256 characters (UTF-8 bytes), with no control characters", "secret");
    body.secret = p.secret;
  }
  return body;
}

/** @internal */
export function webhookId(id: unknown): string {
  if (typeof id !== "string" || id === "") throw new ValidationError("A webhook id looks like wh_0123456789a", "id");
  return id;
}
