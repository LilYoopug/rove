// A webhook endpoint for Rove: checks every delivery's signature over the raw
// body, refuses old timestamps (replays), drops duplicates (a retry has the
// same delivery id), answers at once and handles the event afterwards.
//
//   ROVE_WEBHOOK_SECRET=whsec_... node examples/webhook-receiver.mjs [--port 8080]
//
// Or let it register itself (Rove only delivers to public https addresses,
// so put it behind your HTTPS proxy first); the generated secret is used
// right away and printed once:
//
//   ROVE_API_KEY=rove_... node examples/webhook-receiver.mjs --register https://hooks.example.com/rove
import { createServer } from "node:http";
import { Rove, WebhookVerificationError, verifyWebhook } from "rove-sdk";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith("--") ? [...acc, [a.slice(2), all[i + 1]]] : acc), []),
);
const port = Number(args.port ?? process.env.PORT ?? 8080);
const path = args.path ?? "/rove";
let secret = process.env.ROVE_WEBHOOK_SECRET ?? "";

/** Delivery ids already handled (a bounded set: the oldest go first). */
const seen = new Set();
function firstTime(id) {
  if (seen.has(id)) return false;
  seen.add(id);
  if (seen.size > 5000) seen.delete(seen.values().next().value);
  return true;
}

function handle(delivery) {
  switch (delivery.type) {
    case "ping":
      console.log(`ping from webhook ${delivery.data.webhook}`);
      break;
    case "client": {
      const { change, client } = delivery.data;
      console.log(`client ${client.id} ${change}: ${client.state} / ${client.status}${client.end_reason ? ` (${client.end_reason})` : ""}`);
      break;
    }
    case "job": {
      const { job } = delivery.data;
      for (const run of job.clients) {
        console.log(`job ${job.job} on client ${run.client}: ${run.status}`, run.status === "ok" ? run.values.map((v) => v.value) : run.error ?? "");
      }
      break;
    }
  }
}

const server = createServer((req, res) => {
  if (req.method !== "POST" || req.url !== path) return void res.writeHead(404).end();
  const chunks = [];
  let size = 0;
  req.on("data", (c) => {
    size += c.length;
    if (size > 4 * 1024 * 1024) req.destroy(); // deliveries are far smaller
    else chunks.push(c);
  });
  req.on("end", () => {
    let delivery;
    try {
      // The raw bytes, exactly as received: never JSON parsed and serialised again.
      delivery = verifyWebhook({ body: Buffer.concat(chunks), headers: req.headers, secret, tolerance: 300 });
    } catch (e) {
      const why = e instanceof WebhookVerificationError ? e.code : "error";
      console.warn(`refused a delivery (${why}): ${e.message}`);
      return void res.writeHead(e instanceof WebhookVerificationError ? 401 : 500).end();
    }
    // Answer within Rove's 10 s; do the work after.
    res.writeHead(200, { "content-type": "text/plain" }).end("ok");
    if (firstTime(delivery.id)) setImmediate(() => handle(delivery));
  });
});

server.listen(port, async () => {
  console.log(`listening on :${port}${path}`);
  if (args.register) {
    const rove = new Rove({ userAgent: "webhook-receiver-example/1.0" });
    const hook = await rove.webhooks.create({ url: args.register, events: ["client", "job"] });
    secret = hook.secret ?? secret;
    console.log(`registered ${hook.id} for ${hook.url}; its secret (shown once): ${hook.secret}`);
    const ping = await rove.webhooks.test(hook.id);
    console.log(ping.delivered ? `test ping delivered (HTTP ${ping.status})` : `test ping failed: ${ping.error ?? `HTTP ${ping.status}`}`);
  } else if (!secret) {
    console.error("set ROVE_WEBHOOK_SECRET (or use --register <https url>)");
    process.exit(2);
  }
});
