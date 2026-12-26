// Checking webhook deliveries exactly as Rove signs them:
//
//   x-rove-timestamp: <unix seconds, taken at each attempt>
//   x-rove-signature: v1=<lowercase hex HMAC-SHA256>
//   HMAC key = the webhook secret (UTF-8), message = "<timestamp>.<raw body bytes>"
//
// The server enforces no time window; checking that the timestamp is recent
// (300 s by default here, as Rove's docs advise) stops replays. Retries keep
// the body and delivery id but carry a new timestamp and signature.
import { Buffer } from "node:buffer";
import { createHmac, timingSafeEqual } from "node:crypto";
import { WebhookVerificationError } from "./errors.js";
import type { WebhookDelivery } from "./types.js";

/** Request headers in any common shape: a fetch `Headers`, Node's `req.headers`, or a plain object (names in any case). */
export type HeadersLike =
  | { get(name: string): string | null }
  | Record<string, string | string[] | undefined>;

/** A raw body: the exact bytes received (a Buffer or Uint8Array), or that text. */
export type RawBody = string | Uint8Array | ArrayBuffer;

export interface VerifyWebhookOptions {
  /** The raw request body, exactly as received; not JSON that was parsed and serialised again. */
  body: RawBody;
  headers: HeadersLike;
  /** The webhook's secret (`whsec_...` when Rove made it). */
  secret: string;
  /** Seconds the timestamp may differ from now (default 300). `Infinity` turns the check off. */
  tolerance?: number | undefined;
  /** The current time in ms (default `Date.now()`), for tests. */
  now?: number | undefined;
}

/** Header names Rove sends with every delivery. */
export const WEBHOOK_HEADERS = {
  event: "x-rove-event",
  delivery: "x-rove-delivery",
  timestamp: "x-rove-timestamp",
  signature: "x-rove-signature",
} as const;

function bytes(body: RawBody): Uint8Array {
  if (typeof body === "string") return new TextEncoder().encode(body);
  if (body instanceof ArrayBuffer) return new Uint8Array(body);
  if (ArrayBuffer.isView(body)) return new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
  // Most often a body a framework already parsed (express.json()): its bytes are gone, so nothing can be checked.
  throw new WebhookVerificationError(
    `The body must be the raw request body (a string, Buffer or Uint8Array), not ${body === null ? "null" : typeof body === "object" ? "parsed JSON" : typeof body}: read it with express.raw() or before parsing`,
    "invalid_body",
  );
}

function header(headers: HeadersLike, name: string): string | undefined {
  if (typeof (headers as any)?.get === "function") {
    return (headers as { get(n: string): string | null }).get(name) ?? undefined;
  }
  const h = headers as Record<string, string | string[] | undefined>;
  let v = h[name];
  if (v === undefined) {
    const key = Object.keys(h).find((k) => k.toLowerCase() === name);
    if (key !== undefined) v = h[key];
  }
  return Array.isArray(v) ? v[0] : v;
}

/** The `x-rove-signature` value for a body: `v1=` + hex HMAC-SHA256 of `"<timestamp>.<body>"` under `secret`. */
export function webhookSignature(secret: string, timestamp: string | number, body: RawBody): string {
  const mac = createHmac("sha256", Buffer.from(secret, "utf8"));
  mac.update(`${timestamp}.`, "utf8");
  mac.update(bytes(body));
  return "v1=" + mac.digest("hex");
}

/** Signs a body the way Rove does, giving the headers a delivery would carry (for testing your receiver). */
export function signWebhook(
  secret: string,
  body: RawBody,
  options: { timestamp?: number | undefined; event?: string | undefined; delivery?: string | undefined } = {},
): Record<string, string> {
  const timestamp = String(options.timestamp ?? Math.floor(Date.now() / 1000));
  const out: Record<string, string> = {
    "content-type": "application/json",
    "user-agent": "Rove-Webhooks/1",
    [WEBHOOK_HEADERS.timestamp]: timestamp,
    [WEBHOOK_HEADERS.signature]: webhookSignature(secret, timestamp, body),
  };
  if (options.event) out[WEBHOOK_HEADERS.event] = options.event;
  if (options.delivery) out[WEBHOOK_HEADERS.delivery] = options.delivery;
  return out;
}

/**
 * Checks a delivery and returns its parsed body. Throws a
 * {@link WebhookVerificationError} (`missing_header`, `invalid_signature`,
 * `timestamp_out_of_range`, `invalid_body`, `invalid_secret`) when it isn't
 * from Rove, or not recent. The comparison takes constant time.
 *
 * ```ts
 * // Express: app.post("/rove", express.raw({ type: "*\/*" }), (req, res) => {
 * const delivery = verifyWebhook({ body: req.body, headers: req.headers, secret });
 * ```
 */
export function verifyWebhook(options: VerifyWebhookOptions): WebhookDelivery {
  const { body, headers, secret } = options;
  if (typeof secret !== "string" || secret === "") throw new WebhookVerificationError("No webhook secret to check against", "invalid_secret");
  const ts = header(headers, WEBHOOK_HEADERS.timestamp)?.trim();
  const given = header(headers, WEBHOOK_HEADERS.signature)?.trim();
  if (!ts) throw new WebhookVerificationError("The x-rove-timestamp header is missing", "missing_header");
  if (!given) throw new WebhookVerificationError("The x-rove-signature header is missing", "missing_header");
  if (!/^\d{1,15}$/.test(ts)) throw new WebhookVerificationError("x-rove-timestamp isn't a number of seconds", "timestamp_out_of_range");
  const tolerance = options.tolerance ?? 300;
  const now = (options.now ?? Date.now()) / 1000;
  if (Number.isFinite(tolerance) && Math.abs(now - Number(ts)) > tolerance) {
    throw new WebhookVerificationError(`The delivery's timestamp is more than ${tolerance} s from now`, "timestamp_out_of_range");
  }
  const raw = bytes(body);
  const expected = Buffer.from(webhookSignature(secret, ts, raw), "utf8");
  let ok = false;
  for (const part of given.split(/[\s,]+/)) {
    const candidate = Buffer.from(part, "utf8");
    if (candidate.length === expected.length && timingSafeEqual(candidate, expected)) ok = true;
  }
  if (!ok) throw new WebhookVerificationError("The signature doesn't match (wrong secret, or the body was changed)", "invalid_signature");
  let parsed: unknown;
  try {
    parsed = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(raw));
  } catch {
    throw new WebhookVerificationError("The body isn't JSON", "invalid_body");
  }
  if (!parsed || typeof parsed !== "object" || typeof (parsed as any).type !== "string") {
    throw new WebhookVerificationError("The body isn't a Rove delivery", "invalid_body");
  }
  return parsed as WebhookDelivery;
}

/** Like {@link verifyWebhook}, but answers true or false. */
export function isValidWebhook(options: VerifyWebhookOptions): boolean {
  try {
    verifyWebhook(options);
    return true;
  } catch {
    return false;
  }
}
