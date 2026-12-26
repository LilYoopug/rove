// verifyWebhook against vectors computed independently (Python's hmac), and
// every way a delivery can be refused.
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { WEBHOOK_HEADERS, WebhookVerificationError, isValidWebhook, signWebhook, verifyWebhook, webhookSignature } from "../../dist/esm/index.js";

// secret, timestamp, body (hex), signature: hmac.new(secret.encode(), ts.encode() + b"." + body, sha256)
const VECTORS = [
  {
    secret: "whsec_0123456789abcdef0123456789abcdef0123456789abcdef",
    ts: "1766703600",
    body: "7b226964223a22646c5f30303030303030303030303030303031222c2274797065223a2270696e67222c2263726561746564223a313736363730333630303030302c2264617461223a7b22776562686f6f6b223a2277685f3031323334353637383961227d7d",
    sig: "v1=8d16b9bd4ed6b1f4adc3b692333a5ff522c8a862e50734c38aa67fcc335b0f7e",
  },
  {
    secret: "a long random string",
    ts: "1766703601",
    body: "7b226964223a22646c5f30303030303030303030303030306666222c2274797065223a226a6f62222c2263726561746564223a312c2264617461223a7b226a6f62223a7b226a6f62223a226a6f625f31222c227374617465223a22646f6e65227d7d7d",
    sig: "v1=bbe3bdf9c78b2e6c53d901822c9ebcac51fbc840b62c1977e19690a55d35c2be",
  },
  {
    secret: "sécret-ünicode-☃-16+",
    ts: "1766703602",
    body: "7b2274797065223a22636c69656e74222c2274657874223a2268c3a96c6c6f20e2988320f09f9880227d",
    sig: "v1=66b999375592bee526edd5fa779d99514daea7ab06298953b0a069ab2f37999f",
  },
  { secret: "exactly16chars!!", ts: "0", body: "", sig: "v1=da23fecdd0b943c8b9d41bffea5c2383b4914110d1284f447470100352dc0d89" },
];

describe("webhookSignature", () => {
  for (const v of VECTORS) {
    test(`vector ts=${v.ts}`, () => {
      const raw = Buffer.from(v.body, "hex");
      assert.equal(webhookSignature(v.secret, v.ts, raw), v.sig);
      assert.equal(webhookSignature(v.secret, Number(v.ts), new Uint8Array(raw)), v.sig);
      assert.equal(webhookSignature(v.secret, v.ts, raw.toString("utf8")), v.sig);
      assert.equal(webhookSignature(v.secret, v.ts, raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.length)), v.sig);
    });
  }
});

describe("verifyWebhook", () => {
  const v = VECTORS[0];
  const raw = Buffer.from(v.body, "hex");
  const now = Number(v.ts) * 1000;
  const headers = { "x-rove-timestamp": v.ts, "x-rove-signature": v.sig, "x-rove-event": "ping", "x-rove-delivery": "dl_0000000000000001" };

  test("accepts a real delivery and returns the parsed body", () => {
    const d = verifyWebhook({ body: raw, headers, secret: v.secret, now });
    assert.equal(d.type, "ping");
    assert.equal(d.data.webhook, "wh_0123456789a");
    assert.equal(d.id, "dl_0000000000000001");
  });

  test("headers as a fetch Headers object, Node's lowercase object, or any case", () => {
    assert.ok(verifyWebhook({ body: raw, headers: new Headers(headers), secret: v.secret, now }));
    const mixed = { "X-Rove-Timestamp": v.ts, "X-ROVE-SIGNATURE": [v.sig] };
    assert.ok(verifyWebhook({ body: raw.toString("utf8"), headers: mixed, secret: v.secret, now }));
  });

  test("the timestamp window: 300 s by default, configurable, Infinity turns it off", () => {
    assert.ok(verifyWebhook({ body: raw, headers, secret: v.secret, now: now + 299_000 }));
    assert.throws(() => verifyWebhook({ body: raw, headers, secret: v.secret, now: now + 301_000 }), (e) => e instanceof WebhookVerificationError && e.code === "timestamp_out_of_range");
    assert.throws(() => verifyWebhook({ body: raw, headers, secret: v.secret, now: now - 301_000 }), /more than 300 s/);
    assert.ok(verifyWebhook({ body: raw, headers, secret: v.secret, now: now + 3_000_000, tolerance: Infinity }));
    assert.throws(() => verifyWebhook({ body: raw, headers, secret: v.secret, now: now + 11_000, tolerance: 10 }), /10 s/);
    assert.throws(() => verifyWebhook({ body: raw, headers: { ...headers, "x-rove-timestamp": "12.5" }, secret: v.secret, now, tolerance: Infinity }), /seconds/);
  });

  test("a wrong secret, a changed body, a changed timestamp, a bad signature", () => {
    const bad = (o, code) => assert.throws(() => verifyWebhook({ body: raw, headers, secret: v.secret, now, ...o }), (e) => e instanceof WebhookVerificationError && e.code === code);
    bad({ secret: "whsec_wrong" }, "invalid_signature");
    bad({ body: Buffer.concat([raw, Buffer.from(" ")]) }, "invalid_signature");
    bad({ headers: { ...headers, "x-rove-timestamp": String(Number(v.ts) + 1) }, now: now + 1000 }, "invalid_signature");
    bad({ headers: { ...headers, "x-rove-signature": v.sig.toUpperCase() } }, "invalid_signature");
    bad({ headers: { ...headers, "x-rove-signature": v.sig.slice(0, -2) } }, "invalid_signature");
    bad({ headers: { ...headers, "x-rove-signature": "v0=" + v.sig.slice(3) } }, "invalid_signature");
    bad({ headers: { "x-rove-signature": v.sig } }, "missing_header");
    bad({ headers: { "x-rove-timestamp": v.ts } }, "missing_header");
    bad({ secret: "" }, "invalid_secret");
    assert.equal(isValidWebhook({ body: raw, headers, secret: "nope", now }), false);
    assert.equal(isValidWebhook({ body: raw, headers, secret: v.secret, now }), true);
  });

  test("several signatures in one header (secret rotation): any match passes", () => {
    const h = { ...headers, "x-rove-signature": `v1=${"0".repeat(64)}, ${v.sig}` };
    assert.ok(verifyWebhook({ body: raw, headers: h, secret: v.secret, now }));
  });

  test("a signed body that isn't a delivery is refused", () => {
    const body = "not json";
    const h = signWebhook("a".repeat(16), body, { timestamp: 100 });
    assert.throws(() => verifyWebhook({ body, headers: h, secret: "a".repeat(16), now: 100_000 }), (e) => e.code === "invalid_body");
    const arr = "[1,2]";
    const h2 = signWebhook("a".repeat(16), arr, { timestamp: 100 });
    assert.throws(() => verifyWebhook({ body: arr, headers: h2, secret: "a".repeat(16), now: 100_000 }), (e) => e.code === "invalid_body");
  });

  test("signWebhook makes the headers Rove sends, and they verify", () => {
    const body = JSON.stringify({ id: "dl_1", type: "job", created: 1, data: { job: {} } });
    const h = signWebhook("whsec_test_secret_123", body, { event: "job", delivery: "dl_1" });
    assert.equal(h["user-agent"], "Rove-Webhooks/1");
    assert.equal(h[WEBHOOK_HEADERS.event], "job");
    assert.equal(h[WEBHOOK_HEADERS.delivery], "dl_1");
    assert.match(h[WEBHOOK_HEADERS.signature], /^v1=[0-9a-f]{64}$/);
    assert.equal(verifyWebhook({ body, headers: h, secret: "whsec_test_secret_123" }).type, "job");
  });
});
