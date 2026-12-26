# rove-sdk for Node.js

The official Node.js SDK for the [Rove API](https://docs.rove.wtf/rove-api): launch and stop Rove clients,
run Luau in them and get the results, read and follow their console, stream events over WebSocket, check
webhook signatures, and drive the player (keys, WASD, jumping, walking, turning, clicks and taps).

- TypeScript types for every request and answer, ESM and CommonJS builds.
- No runtime dependencies. Node 18 or newer; Bun and Deno work too.
- Typed errors, automatic retries where they are safe, an event stream that reconnects by itself.
- A command line tool, `rove-sdk`.

```js
import { Rove } from "rove-sdk";

const rove = new Rove(); // reads ROVE_API_KEY
const [bot] = await rove.clients.launchAndWait({ placeId: 1818, account: "Main" });
console.log(await bot.eval("return game.PlaceId, #game.Players:GetPlayers()")); // [1818, 6]
await bot.move("forward", 2000);
await bot.jump();
await bot.stop();
```

## Contents

- [Install](#install)
- [Get a key](#get-a-key)
- [Quick start](#quick-start)
- [Configuration](#configuration)
- [Reference](#reference)
- [Errors and retries](#errors-and-retries)
- [Events](#events)
- [Webhooks](#webhooks)
- [Input helpers](#input-helpers)
- [Command line](#command-line)
- [Examples](#examples)
- [Limits](#limits)
- [Runtimes](#runtimes)
- [Development](#development)
- [License](#license)

## Install

From a GitHub release (the `.tgz` asset of the `sdk-node-v1.0.0` release):

```bash
npm install https://github.com/alexkkork/rove/releases/download/sdk-node-v1.0.0/rove-sdk-1.0.0.tgz
```

From the repository:

```bash
git clone https://github.com/alexkkork/rove.git
cd rove/sdk/node
npm ci
npm pack                      # builds dist/ and writes rove-sdk-1.0.0.tgz
cd /path/to/your/project
npm install /path/to/rove/sdk/node/rove-sdk-1.0.0.tgz
```

The package will also be published to npm as `rove-sdk` (`npm install rove-sdk`).

## Get a key

1. Open [play.rove.wtf](https://play.rove.wtf) and sign in with Discord.
2. **Settings → API keys → new key**. Pick its scopes and copy it (it is shown once).

| Scope | What it allows |
|---|---|
| `read` | status, clients, logs, the event stream, webhooks |
| `control` | launch, stop, rejoin and remove clients |
| `execute` | run Luau (`execute`, jobs, and every input helper) |
| `accounts` | list your Roblox accounts (names and ids, never sign-ins) |

A key acts on the Rove session your Discord account last linked on play.rove.wtf: the clients and accounts you
see there. Keep it on your server or bot: it is a password. Every call that reaches the session (status, clients,
`execute`, logs, accounts) and an open event stream keep that session alive (`jobs.get` and the webhook routes
don't); a session nobody uses for 10 minutes ends and its clients stop.

## Quick start

```js
// ESM
import { Rove, ExecutionError } from "rove-sdk";
// CommonJS
const { Rove, ExecutionError } = require("rove-sdk");

const rove = new Rove({ apiKey: process.env.ROVE_API_KEY });

// Who am I, and is my session up?
const status = await rove.status();
console.log(status.user.name, status.session.active, `${status.session.running}/${status.session.max_clients}`);

// A local Luau sandbox: no Roblox account needed.
const [sandbox] = await rove.clients.launchAndWait({ sandbox: true });

// Run Luau and wait for the result.
const job = await rove.execute('print("hi")\nreturn 6 * 7', { clients: [sandbox.id] });
const run = job.clients[0];
console.log(run.status, run.values, run.output.map((l) => l.text)); // ok [{type:"number",value:"42"}] ["hi"]

// Or through the handle: values come back converted.
const [answer] = await sandbox.eval("return 6 * 7"); // 42

// A game client on one of your accounts (label, display name, user name or Roblox user id).
const [bot] = await rove.clients.launchAndWait({ placeId: 1818, account: "Main" });

// Follow everything that happens.
const stream = rove.events.connect({ kinds: ["client", "job"] });
stream.on("client", (e) => console.log(e.change, e.client.id, e.client.state, e.client.status));

await rove.clients.stopAll();
await stream.close();
```

## Configuration

```js
const rove = new Rove({
  apiKey: "rove_…",                       // default: ROVE_API_KEY, then ROVE_KEY
  baseUrl: "https://api.rove.wtf/api/v1", // default: ROVE_API_URL, then ROVE_BASE_URL, then this; a bare origin gets /api/v1
  timeout: 30_000,                        // ms per HTTP answer (waiting calls add their own wait); 0: none
  maxRetries: 2,                          // see "Errors and retries"
  maxRetryDelay: 60_000,                  // longest Retry-After waited out automatically
  userAgent: "my-bot/2.1",                // added after rove-sdk-node/1.0.0 (node/22.x; linux)
  fetch: customFetch,                     // default: the global fetch
  webSocket: "auto",                      // "auto" | "builtin" | "global" | a WebSocket class
});
```

Every method takes `RequestOptions` last: `{ signal, timeout, maxRetries }`. `signal` (an `AbortSignal`) cancels
the request and any waiting the method does.

The key is kept out of `console.log` / `util.inspect` and `JSON.stringify` of every SDK object (the client, its
resources, client handles, event streams) and out of every error, so logging them doesn't leak it. `new Rove()`
throws `RoveError` with code `missing_api_key` when there is no key, and `invalid_api_key` (without quoting it) for
one with a character no key has: a space or line break inside it, or a non-ASCII character picked up when copying it.

Answers are the API's JSON as it is (snake_case fields, times in milliseconds since the Unix epoch), fully typed:
`Client`, `Job`, `ClientRun`, `LogLine`, `Account`, `Webhook`, `Status`, `RoveEvent`, ... Options you pass are
camelCase.

## Reference

### Status

| Method | API | Notes |
|---|---|---|
| `rove.status()` | `GET /status` | Your key, Discord user, session (`linked`, `active`, `clients`, `running`, `max_clients`, `idle_minutes`) and the server's load. Never 409: an ended or unlinked session reads `{ linked: false, active: false }`. |
| `rove.index()` | `GET /api/v1` | Needs no key: `{ name, version, docs }`. |

### Clients: `rove.clients`

| Method | API | Notes |
|---|---|---|
| `list()` | `GET /clients` | Every client, in id order. Ended clients stay until removed. |
| `get(id)` | `GET /clients/:id` | `NotFoundError` (`client_not_found`) for an id you don't have. |
| `launch(params)` | `POST /clients` | Answers at once (`202`): `{ batch, expected, clients, note }`; `clients` holds those seen within about 4 s. |
| `launchAndWait(params, { timeout, interval, throwOnFailure })` | | Launches, then waits until every new client is `ready`; resolves with their handles. |
| `launchPrivateServer({ link, accounts, serverMode, gameName })` | MCP `join_game` | Joins a private server by its link (the REST launch takes none). |
| `stop(id \| ids \| "all")` | `POST /clients/:id/stop`, `POST /clients/stop` | Resolves with the ids being stopped. `"all"` with none running throws `ConflictError` `no_clients`. |
| `stopAll()` | | Like `stop("all")`, but resolves with `[]` when none was running. |
| `rejoin(id, { sameServer })` | `POST /clients/:id/rejoin` | Leaves and joins again: a **new** client (`replaces` = the old id, which stays in the list, ended). Refused (`RejectedError`) for sandboxes and private-server clients. |
| `remove(id)` | `DELETE /clients/:id` | Only ended clients: `ConflictError` `client_running` otherwise. |
| `removeEnded()` | | Removes every ended client (not those waiting to rejoin). |
| `waitUntilReady(id, { timeout, interval })` | | Polls until `ready`; `ClientEndedError` if it ends or fails first. |
| `handle(id)` / `rove.client(id)` | | A `ClientHandle` (no request). |

Launch parameters (anything left out comes from your saved launch settings on play.rove.wtf):

```js
await rove.clients.launch({ placeId: 1818, account: "Main" });                    // one account
await rove.clients.launch({ placeId: 1818, accounts: ["Main", 123456789], serverMode: "same", staggerSeconds: 10 });
await rove.clients.launch({ placeId: 1818, account: "Alt", jobId: "0f8fad5b-d9cb-469f-a165-70867728950e" }); // that server
await rove.clients.launch({ sandbox: 2, options: { physics: false } });            // two sandboxes
await rove.clients.launch({
  placeId: 1818, account: "Main",
  options: { endless: false, minutes: 30, autoRejoin: true, physics: true, lightweight: false, luaMemoryMib: 128 },
});
await rove.clients.launchPrivateServer({ link: "https://www.roblox.com/share?code=…&type=Server", accounts: ["Main"] });
```

| Field | Values | Notes |
|---|---|---|
| `placeId` | a place id | Required unless `sandbox`. |
| `account` / `accounts` | label, display name, user name (any case, a leading `@` is fine), Roblox user id, or Rove account id | One of the two; at most 20. A name matching two accounts is refused; use the user id. |
| `jobId` | a server id (8-4-4-4-12 hex) | Join that server. |
| `serverMode` | `any`, `same`, `spread` | `same`: everyone on one server; `spread`: a different server each. |
| `sandbox` | `true` or 1-8 | Local Luau sandboxes: no game, no account. At most your free room (3 running clients per session). |
| `staggerSeconds` | 0-60 | Pause between accounts (the server clamps to 60). |
| `options.minutes` | 1-60 | Session timer when not `endless` (checked even with `endless`). |
| `options.endless` | boolean | No timer. Saved default: on, also for sandboxes. |
| `options.autoRejoin` | boolean | Rejoin after an unplanned disconnect (at most 3 in 10 minutes). Always off for sandboxes. |
| `options.physics` / `options.lightweight` | boolean | Physics is on by default, also for sandboxes. |
| `options.luaMemoryMib` | 8-512 | Luau memory limit (default 64). |

The SDK checks these with the server's own rules before sending (`ValidationError`), because the server spends a
launch token even on a launch it then refuses.

A `Client`: `id`, `label`, `sandbox`, `state` (`starting`, `ready`, `rejoining`, `ended`, `failed`), `status`
(`starting`, `signing in`, `joining`, `connecting`, `loading`, `in game`, `sandbox`, `leaving`, `ended`, ...),
`phase`, `luau_ready`, `account`, `game` (`place_id`, `job_id`, `name`, `private`), `started_at`, `connected_at`,
`ended_at`, `end_reason`, `rejoin_at`, `memory_bytes`, `cpu_percent`, `ping_ms`. A client being stopped has no state
of its own: it shows `status: "leaving"` with `ready` or `starting` until its process exits (up to 6 s).

### Client handles: `rove.client(id)`

```js
const bot = rove.client(3);
await bot.get();                                  // the Client
await bot.waitUntilReady();                       // or bot.waitFor("ended"), bot.waitFor((c) => c.ping_ms < 100)
const run = await bot.execute("return 1 + 1");    // its ClientRun: status, values, error, output
const [n, name] = await bot.eval("return 1 + 1, game.Players.LocalPlayer.Name"); // converted; throws ExecutionError unless ok
const raw = await bot.evalRaw("return Vector3.new(1, 2, 3)");                   // [{ type: "Vector3", value: "1, 2, 3" }]
const page = await bot.logs({ after: 0 });
for await (const line of bot.followLogs({ tail: 20, signal: AbortSignal.timeout(10_000) })) console.log(line.text);
const { clients: [next] } = await bot.rejoin({ sameServer: false }); // a NEW client; bot (the old one) has ended
await rove.client(next.id).stop();
await bot.remove();                               // the ended one, from the list
```

The [input helpers](#input-helpers) are on handles too.

### Running Luau: `rove.execute` and `rove.jobs`

```js
const job = await rove.execute(source, {
  clients: "all",       // "all" (every client still running), an id, or a list of ids
  wait: true,           // wait for the result (default); false: the job comes back at once
  timeout: 30_000,      // ms to wait in all; then JobTimeoutError (its .job holds the state so far)
  throwOnError: false,  // true: ExecutionError when any client's run isn't "ok"
  pollInterval: 250,    // after the server's own wait (60 s at most), the SDK polls GET /jobs/:id
});
for (const run of job.clients) {
  if (run.status === "ok") console.log(run.client, run.values);
  else console.log(run.client, run.status, run.error);
}

const later = await rove.execute(source, { wait: false });  // state "running"
const done = await rove.jobs.wait(later, { timeout: 120_000 });
const again = await rove.jobs.get(later.job);               // as it is now
```

- A job is `done` when no client is `queued` or `running`. Per client `status`: `ok` (with `values`), `error`
  (compile or runtime error, positions relative to your script: `script:2: attempt to index nil with 'x'`),
  `queued` (its Luau wasn't ready; it runs once it is), `running`, `busy` (8 scripts already queued), `not_running`,
  `failed`, `ended`, `timeout` (10 minutes), `session_ended`.
- `values`: at most 20, each `{ type: typeof(v), value: tostring(v) }` (type at most 40 bytes, value 4000).
  `luauToJs(v)` converts the exact ones (numbers, booleans, nil, strings).
- `output`: what that client printed during the run, at most 1000 lines or 256 KiB (`output_truncated`). Lines
  over the console's rate cap (500 lines a second, bursts of 1000) never reach it, without `output_truncated`.
- Scripts are at most 1 MiB **as Rove sends them to the client**: the script goes inside a Luau string, where each
  `\`, `"`, line break and tab takes two bytes and other control characters four, next to about 1.8 KB of Rove's own
  framing. So a script close to 1 MiB (an obfuscated one full of `\` escapes, say) can be over. The SDK measures it
  that way and throws `PayloadTooLargeError` (`too_large`) before sending; the server would refuse it with
  `RejectedError` "Scripts are limited to 1 MiB" after spending a run token.
- Strings must be valid Unicode: one with a lone UTF-16 surrogate (half of an emoji, from slicing a string) has no
  UTF-8 form, so the SDK refuses it with a `ValidationError` naming the field instead of sending a body the server
  can't read.
- A client sends a run's console output in one message while the script runs without yielding, and drops a message
  over 64 KiB (the console then shows "Large console result omitted"). The run's result goes with it: the job stays
  `running`, so `execute` ends in `JobTimeoutError`. A script that prints a lot should yield now and then
  (`task.wait()`); 1000 short lines are fine.
- Jobs are kept 15 minutes after they finish, in the memory of the server process that ran them; a `NotFoundError`
  (`job_not_found`) from `jobs.get` means it is gone.
- `POST /execute` is not retried after it may have reached the server (a run is not safe to repeat); 429 answers
  are retried, because the server ran nothing.

### Logs: `rove.logs`

```js
const page = await rove.logs.list({ client: 3, after: 0, limit: 200 });   // { lines, next, more }
let after = 0;
for (;;) {                                         // page with after = next until more is false
  const p = await rove.logs.list({ after, limit: 1000 });
  handle(p.lines);
  if (!p.more) break;
  after = p.next;
}
for await (const line of rove.logs.iterate({ after: 0, levels: ["print", "warn", "error"] })) { /* … */ }
const hits = await rove.logs.search("teleport", { client: 3 });          // { lines (newest first), more: null, search: true }
for await (const hit of rove.logs.searchAll("error", { max: 1000 })) { /* pages back with before */ }
const ac = new AbortController();
for await (const line of rove.logs.follow({ tail: 20, signal: ac.signal })) console.log(line.client, line.text);
```

- A `LogLine`: `seq` (session-wide, increasing, with gaps), `client`, `ts`, `level` (`print`, `warn`, `error`,
  `result`, `input`, `notice`, `skipped`), `text` (at most 4 KiB), `repeat` (the same line came N times in a row; it
  can grow later under the same `seq`).
- Paging reads the newest 5000 lines of the session (2000 per client); a page can be short, even empty, while `more`
  is true. Search reads the whole history on disk: at most 200 hits a call, newest first; `searchAll` pages back.
- `follow` polls (every second once caught up), waits out network trouble and 429/5xx answers, and ends when
  `signal` aborts or you break out of the loop. `latestSeq()` gives the seq to follow from.

### Accounts: `rove.accounts`

`list()` (`GET /accounts`, scope `accounts`): `Account[]` with `id`, `label`, `user_id`, `user_name`,
`display_name`, `alias`, `group`, `favorite`, `status` (`valid` or `expired`). Never cookies. Accounts are added
on play.rove.wtf. `matchAccount(accounts, name)` picks one the way a launch does.

### Webhooks: `rove.webhooks`

| Method | API | Notes |
|---|---|---|
| `list()` | `GET /webhooks` | `{ webhooks, max }` (5), oldest first, never secrets. |
| `create({ url, events, clients, secret })` | `POST /webhooks` | `events`: `client`, `job` (default both); `clients`: only these (default all); `secret`: 16-256 bytes of UTF-8 with no control characters. Leave `secret` out and Rove makes one: it is in the answer (`webhook.secret`) this once. A 6th: `ConflictError` `limit_reached`. |
| `remove(id)` | `DELETE /webhooks/:id` | |
| `test(id)` | `POST /webhooks/:id/test` | Sends a `ping` now: `{ delivered, status, error, delivery }`. |

See [Webhooks](#webhooks) for receiving them.

### MCP: `rove.mcp`

The same key also works with Rove's [MCP server](https://docs.rove.wtf/mcp) (80 tools: pathfinding walks, the
GUI by its text, world observation, private servers, ...). `rove.mcp.listTools()`, `rove.mcp.callTool(name, args)`
(throws the typed error the tool reports, unless `throwOnError: false`) and `rove.mcp.call(method, params)` for any
JSON-RPC method.

### Helpers

`luauString(text)` (a Luau string literal holding any text exactly, safe to paste into a script),
`luauToJs(value)`, `keyName("space")` (an `Enum.KeyCode` name), `parsePath('PlayerGui.Menu["Play"]')`,
`matchAccount`, `VERSION`, `DEFAULT_BASE_URL`.

## Errors and retries

Every error is a `RoveError` with `status` (HTTP status, if an answer came), `code` (the API's `error.code`, or the
SDK's own), `message` (the API's text), `retryAfter` (seconds), `requestId` (when the server sends one; Rove's API
sends none today), `method`, `url` and `body`.

| Class | When |
|---|---|
| `BadRequestError` | 400 `bad_request` |
| `ValidationError` (a `BadRequestError`) | The SDK refused to send: the server would reject it (or couldn't read it: a lone surrogate). `status` undefined, `code` `invalid_request`, `field` names the field. |
| `AuthenticationError` | 401 `unauthorized` (no key, a wrong or revoked one), and code `revoked` when the event stream was closed for it |
| `ForbiddenError` | 403 `missing_scope`; `scope` names the scope |
| `NotFoundError` | 404: `not_found`, `client_not_found`, `account_not_found`, `job_not_found`, `webhook_not_found` |
| `ConflictError` | 409: `no_clients`, `client_running`, `limit_reached` ... |
| `NotLinkedError` (a `ConflictError`) | 409 `not_linked`: no Rove session is linked to your Discord account. Open play.rove.wtf and sign in with Discord. |
| `SessionEndedError` (a `ConflictError`) | 409 `session_ended`: the linked session ended. Only the first request after the end says so; the next ones get `NotLinkedError` until a new session is linked. |
| `PayloadTooLargeError` | 413 `too_large`: a script over 1 MiB, or a body over 2 MiB. The SDK checks scripts before sending (then `status` is undefined), counting the escaping Rove adds |
| `RejectedError` | 422 `rejected`: Rove said no (client limits, an account that needs signing in again, a sandbox rejoin ...) |
| `RateLimitError` | 429 `rate_limited`; `retryAfter` in seconds |
| `ServerError` | 5xx: `internal`, `not_available` (501), `disabled` (503: the API is switched off) |
| `TimeoutError` | No answer in time, or a wait ran out (`waitUntilReady`, `launchAndWait`, `stream.waitFor`) |
| `JobTimeoutError` (a `TimeoutError`) | `execute` / `jobs.wait` gave up while the job still ran; `job` is its last state |
| `ConnectionError` | DNS, refused or reset connections, TLS ... |
| `ExecutionError` | `throwOnError`, `eval`, input helpers: a client's run wasn't `ok`; `job` and `failures` |
| `ClientEndedError` | A client the SDK waited for ended or failed; `client` |
| `RoveError` (code `invalid_response`) | A success answer that isn't JSON: the base URL leads to something that isn't Rove's API (a web page, a proxy) |
| `WebhookVerificationError` | `verifyWebhook` refused a delivery; `code` says why |
| `McpError` | A JSON-RPC error from the MCP server; `rpcCode` |

```js
import { Rove, RateLimitError, NotLinkedError, SessionEndedError, ExecutionError, RejectedError } from "rove-sdk";

try {
  await rove.execute("return workspace.Missing.Value", { clients: [3], throwOnError: true });
} catch (e) {
  if (e instanceof ExecutionError) console.log(e.failures.map((f) => `${f.client}: ${f.error}`));
  else if (e instanceof SessionEndedError || e instanceof NotLinkedError) console.log("open play.rove.wtf and sign in with Discord");
  else if (e instanceof RejectedError) console.log("Rove said:", e.message);
  else if (e instanceof RateLimitError) console.log(`slow down: retry in ${e.retryAfter} s`);
  else throw e;
}
```

Retries (`maxRetries`, default 2, with exponential backoff and jitter):

- **429** is retried on every route after `Retry-After` (the server did nothing with the request), when that is at
  most `maxRetryDelay` (60 s); longer waits (the 5-minute lockout after 20 wrong keys) throw at once.
- **Connections that never opened** (refused, DNS) are retried on every route.
- **Timeouts, broken connections and 5xx** are retried only for requests that are safe to send twice: `GET`,
  `DELETE`, and stopping clients. `POST /clients`, `POST /execute`, `POST /webhooks`, rejoin and webhook tests are
  not, because the first try may have done its work. A `DELETE` retried after it worked counts as done.

## Events

`rove.events.connect(options)` opens `GET /events` (scope `read`) over WebSocket and keeps it open: it reconnects
with backoff after drops, waits out 429s and `not_linked` (until a session is linked again), sends a keepalive
`{"type":"ping"}` every 30 s (which also keeps your Rove session in use), and ends for good on an answer that won't
change by trying again (401, 403, 400, or a 404 or a web page when the base URL is wrong) or a revoked key.

```js
const stream = rove.events.connect({
  kinds: ["client", "output", "job", "batch"],  // default all four; hello, session, gap, pong, closing always come
  clients: [3, 4],                              // only these clients (also filters job events)
  reconnect: { maxAttempts: Infinity, initialDelay: 500, maxDelay: 30_000, whenNotLinked: true },
  keepAlive: 30_000,                            // ms between {"type":"ping"}s; false or 0: none
  resume: true,
});

// Callbacks
stream.on("client", (e) => console.log(e.change, e.client.id, e.client.state));  // added, updated, ended, removed
stream.on("output", (e) => e.lines.forEach((l) => console.log(`#${e.client} ${l.text}`)));
stream.on("job", (e) => console.log(e.job.job, e.job.clients.map((c) => c.status)));
stream.on("batch", (e) => console.log(`${e.batch.launched}/${e.batch.total}`, e.batch.note));
stream.on("reconnecting", ({ attempt, delay, error }) => console.log(`reconnecting in ${delay} ms`, error?.message));
stream.on("close", ({ code, error }) => console.log("closed", code, error?.message));

const hello = await stream.ready;           // the greeting is in; stream.clients holds the snapshot
console.log(stream.clients.map((c) => c.id));

// Async iteration (each iterator gets every event from when it starts; the loop runs until you break or close)
for await (const e of stream.iterate("client", "job")) {
  if (e.type === "job") {
    console.log(e.job.state);
    break;
  }
}

// One event
const ended = await stream.waitFor((e) => e.type === "client" && e.change === "ended" && e.client.id === 3, { timeout: 60_000 });

await stream.close();                       // resolves when closed; iterators end
```

Event types: `hello` (`key`, `kinds`, `clients`), `session` (`active`, `ended`, `not_linked`), `clients` (a
snapshot of every client, on each attach), `client` (`change`, `client`), `output` (`client`, `lines`, `dropped`),
`job` (`job`), `batch` (`batch`), `gap` (events were dropped), `pong`, `closing` (`reason: "revoked"`). Stream
life: `open`, `disconnect`, `reconnecting`, `error`, `close`. `event` gets every server event.

What the protocol allows, and what the SDK adds:

- The server has no event ids and no replay. After a reconnect the SDK compares the new `clients` snapshot with
  the last one and emits the client changes it missed (`replayed: true`), and reads the output lines it missed back
  from `GET /logs` (`replayed: true`), leaving out lines from before the stream started. Job results that finished
  while it was away are in `GET /jobs/:id` for 15 minutes.
- Output lines can be sent again under the same `seq` with a higher `repeat`; the SDK passes on a line only when it
  is new or its `repeat` grew.
- The server sends no close code (you see 1005, or 1006 after closing yourself). Both are normal after `close()` or
  `closing`.
- Filters are fixed for a stream's life. At most 3 streams per person (the 4th gets a 429 with `Retry-After: 30`,
  which the stream waits out).
- An open stream keeps your session alive. After the session is linked again on play.rove.wtf, the stream follows
  it by itself (a fresh `clients` snapshot, no new `session` event).
- WebSockets: Node 22+, Bun and Deno have a global `WebSocket`; on Node 18 and 20 the SDK uses its own RFC 6455
  client (`webSocket: "builtin"`), which also reports a refused handshake as the typed error with the server's
  message. Pass the `ws` package's class as `webSocket` if you prefer it. `auth: "query"` sends the key as
  `?token=` for WebSockets that can't set headers.

## Webhooks

Rove POSTs JSON to your HTTPS address (public addresses only) when a client changes (`client`) or a run finishes
(`job`):

```
POST https://your.server/rove
content-type: application/json
user-agent: Rove-Webhooks/1
x-rove-event: client | job | ping
x-rove-delivery: dl_0123456789abcdef
x-rove-timestamp: 1766703600
x-rove-signature: v1=<hex HMAC-SHA256 of "<timestamp>.<raw body>" under your webhook's secret>

{"id": "dl_0123456789abcdef", "type": "client", "created": 1766703600123, "data": {"change": "ended", "client": {…}}}
```

Check every delivery with `verifyWebhook` over the **raw** body (not JSON you parsed and serialised again). It
compares in constant time, refuses timestamps more than 300 s from now (`tolerance`), and returns the parsed,
typed delivery:

```js
import { createServer } from "node:http";
import { verifyWebhook, WebhookVerificationError } from "rove-sdk";

createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", () => {
    try {
      const delivery = verifyWebhook({ body: Buffer.concat(chunks), headers: req.headers, secret: process.env.ROVE_WEBHOOK_SECRET });
      if (delivery.type === "client") console.log(delivery.data.change, delivery.data.client.id);
      if (delivery.type === "job") console.log(delivery.data.job.job, delivery.data.job.state);
      res.writeHead(200).end("ok");
    } catch (e) {
      res.writeHead(e instanceof WebhookVerificationError ? 401 : 500).end();
    }
  });
}).listen(8080);
```

With Express: `app.post("/rove", express.raw({ type: "*/*" }), (req, res) => verifyWebhook({ body: req.body, headers: req.headers, secret }))`.
A body some middleware already parsed (`express.json()`) can't be checked: `verifyWebhook` refuses it with
`WebhookVerificationError` `invalid_body`.
`isValidWebhook(...)` answers true or false; `signWebhook(secret, body)` makes the headers Rove would send (for
testing a receiver); `webhookSignature(secret, timestamp, body)` is the bare signature.

Delivery rules worth knowing:

- Answer with a 2xx within 10 s. Failed deliveries are retried after 5 s, 30 s, 2 min and 10 min; a retry has the
  same body and `x-rove-delivery` but a new timestamp and signature. Use the delivery id to drop duplicates.
- 50 failed **attempts** in a row (retries count) pause a webhook for good (`disabled`): about 10 undeliverable
  events. Delete it and make it again.
- `client` deliveries come from a check of your clients every 3 s: changes between two checks merge (a client that
  starts and ends within 3 s may arrive only as `added` with its final state), and clients that already existed
  when the webhook was made get no `added`. For every change as it happens, use the event stream.
- Webhooks belong to your Discord account, not to the key that made them, and don't keep your session alive.

## Input helpers

People asked for a way to control the player from code: keys, WASD, taps and clicks. Every helper runs a short
Luau script in that one client through `/execute` (scope `execute`; each is one run, from the 1-a-second,
bursts-of-10 run limit) and resolves with what happened.

```js
const bot = rove.client(3);
await bot.waitForCharacter();                 // the character is there and alive: position, state, WalkSpeed ...
await bot.pressKey("e");                      // tap E (down, a frame, up)
await bot.pressKey(["shift", "w"], { hold: 500 });
await bot.holdKey("w");                       // stays down between runs ...
await bot.releaseKey("w");                    // ... until released (releaseAllKeys() lets go of every key that is down)
const walk = await bot.move("forward", 1500); // W for 1.5 s; "back", "left", "right", ["forward", "right"], key names
await bot.jump();                             // Space, waits for the landing: { jumped, states, rise }
await bot.walkTo([120, 5, -40]);              // Humanoid:MoveTo, re-issued, jumps when stuck: { arrived, distance }
await bot.walkTo("Workspace.Shop.Door");      // or an instance
await bot.lookAt("Workspace.Shop");           // face something (character and camera)
await bot.turn(90);                           // turn right 90 degrees
await bot.clickGui('PlayerGui.Menu["Play Button"]'); // a GUI button by its path
await bot.clickAt(640, 360, { button: "left" });     // a screen position (pixels, top bar included)
await bot.tap(640, 360);                             // a touch tap
```

| Helper | What it does |
|---|---|
| `pressKey(key, { hold })`, `holdKey(key)`, `releaseKey(key)`, `releaseAllKeys()` | `VirtualInputManager:SendKeyEvent` with `Enum.KeyCode` names (`E`, `Space`, `LeftShift`); names in any case (`"leftshift"`) and aliases like `"e"`, `"space"`, `"shift"`, `"1"` work; the result lists the KeyCodes used. The game sees them through `UserInputService`, `ContextActionService` and InputActions. `releaseAllKeys()` lets go of every key the client's `UserInputService` sees as down, whichever handle or program held it. |
| `move(direction, ms, { settle })` | Holds W/A/S/D. Directions follow the camera, as for a player. Resolves with `from`, `to` (where it stays after `settle`, default 750 ms), `distance`, `peak`, `walk_speed` and `pulled_back`. |
| `jump({ via, hold, wait })` | Presses Space (or sets `Humanoid.Jump` with `via: "humanoid"`), presses again if the first didn't take, waits for the landing: `jumped`, `states` (HumanoidStateType names), `rise`, `tries`. |
| `walkTo(target, { timeout, within, jump, settle })` | `Humanoid:MoveTo` to a position or an instance, re-issued every 5 s, jumping when stuck for a second, until within `within` studs on the ground (default 2.5) or `timeout` (default 15 s). Resolves (never throws for not getting there) with `arrived`, `pulled_back` (the server moved the character back, after it got there or on the way), `distance`, `closest`, `jumps`. |
| `lookAt(target, { camera })`, `turn(degrees, { camera })` | Turn the `HumanoidRootPart` to face a position or an instance, or by some degrees (positive: right), and by default swing the camera behind it so W walks that way. |
| `clickAt(x, y, { button, hold, gui })`, `tap(x, y)` | `VirtualInputManager` mouse (`SendMouseButtonEvent`) or touch (`SendTouchEvent`) events at a screen position, and the GUI button there is activated (see below). `input` says whether `UserInputService` saw the press. |
| `clickGui(path, { timeout, force, hold })` | Waits for a GUI object by its path (`PlayerGui.Menu["Play Button"]`, `game:GetService("Players").LocalPlayer.PlayerGui.Shop.Buy`, `Workspace.Gates.Gate#2` for the second `Gate`), refuses hidden or non-interactable ones unless `force`, and clicks its middle. |
| `waitForCharacter({ timeout })` | Waits until the LocalPlayer's character is there and alive; its position, look, health, state, WalkSpeed, JumpPower, HipHeight and the place's `authority_mode`. |

What works in Rove's engine (checked in a real game, place 1818 Crossroads, with these helpers):

- **Keys** reach `UserInputService.InputBegan`, `ContextActionService` bindings and InputActions (the place's
  `MoveAction` reads `(0, 1)` while W is down).
- **Clicks and taps**: Rove sends `VirtualInputManager` mouse and touch events to `UserInputService`, but doesn't
  hit-test them against the GUI, so a button would never notice. The helpers therefore also fire the button's own
  signals (`InputBegan`, `MouseButton1Down`, `InputEnded`, `MouseButton1Up`, `MouseButton1Click`, and `Activated`
  when it is `Active`) with `firesignal`, which runs the game's handlers the way a real click does, once per click.
  The result lists the signals fired and how many handlers each had.
- **Walking, jumping, turning, walkTo** work: W moved the character 19.5 studs in 1.2 s and it stayed there; a key
  held in one run and released in another walked 18 studs and stopped at the release; `walkTo` reached a point 12
  studs away; after `lookAt` or `turn(90)` W walked exactly the new way; `jump()` went through Jumping, Freefall and
  Landed and rose 6 studs.
- **Places where the server simulates characters** (`Workspace.AuthorityMode` is `Server`, as in Crossroads) take
  the character's movement from the client's input. Rove sends that input without the camera for now (the
  server-side handshake for it isn't known yet), and some servers then move the character back about 0.3 s after
  it walks, or undo a turn or a `walkTo`; jumps work everywhere. That's why `move` and `walkTo` wait `settle` ms
  before reading where the character stays, and report `pulled_back: true` (and `arrived: false`) when the server
  moved it back. If that happens on every try, rejoin another server (`bot.rejoin({ sameServer: false })`) or use
  a place that leaves movement to the client. `waitForCharacter()` reports the place's `authority_mode`.
- Right after the character spawns, the first walk can go nowhere: give it a couple of seconds.

Each helper throws `ExecutionError` with the reason when it can't run (`The character isn't there (not spawned
yet, or dead)`, `No Button in Players.Name.PlayerGui.Menu`, `There is no Enum.KeyCode.Foo`).

## Command line

The package installs `rove-sdk` (or run `npx rove-sdk`):

```bash
export ROVE_API_KEY=rove_…
rove-sdk status
rove-sdk clients                                  # list; also: get <id>, stop <id…|all>, rejoin <id> [--other-server],
                                                  #   remove <id…|ended>, wait <id>
rove-sdk launch --sandbox 2
rove-sdk launch --place 1818 --account Main --account 123456789 --mode same --wait
rove-sdk exec script.luau --clients 3,4           # a file, - for stdin, or -e 'return game.PlaceId'
echo 'print("hi")' | rove-sdk exec - --clients all
rove-sdk logs --client 3 --limit 50               # or --search text, --after <seq>
rove-sdk logs --follow --tail 20
rove-sdk events --kinds client,job                # JSON lines until Ctrl-C
rove-sdk accounts
rove-sdk webhooks                                 # list; also: create <url> [--events client,job] [--clients 1,2]
                                                  #   [--secret s], remove <id>, test <id>
```

`--json` prints JSON, `--key` and `--url` override the environment. Exit codes: 0 ok, 1 an API or network error,
2 a usage error, 3 a run that failed on a client.

## Examples

In [`examples/`](examples):

- [`farm-bot.mjs`](examples/farm-bot.mjs): launches clients on your accounts, runs a script in each as it gets
  ready, watches the event stream and recovers (relaunches clients that end, waits out a lost session).
- [`webhook-receiver.mjs`](examples/webhook-receiver.mjs): a webhook endpoint with signature checks, a timestamp
  window and duplicate filtering.
- [`discord-bot.mjs`](examples/discord-bot.mjs): a chat-command handler (`!launch`, `!run`, `!stop`, `!clients`,
  `!walk`, `!jump`) ready to plug into discord.js or any bot library.
- [`player-control.mjs`](examples/player-control.mjs): every input helper on one client.

## Limits

| Limit | Value |
|---|---|
| Requests per key | 10 a second, bursts of 30 |
| Requests per person (all keys) | 20 a second, bursts of 60 |
| Launches and rejoins | one every 5 s, bursts of 5 (spent even by a launch that is then refused) |
| Runs (`execute` and input helpers) | 1 a second, bursts of 10; at most 20 still running |
| Webhook changes / tests | one every 10 s, bursts of 20 / one every 5 s, bursts of 3 |
| Event streams | 3 open per person |
| Wrong keys | 20 from one address in 5 minutes lock that address out for 5 minutes |
| Clients | 3 running per session; each server machine has its own cap |
| Scripts / bodies | 1 MiB as Rove sends them (see [Running Luau](#running-luau-roveexecute-and-rovejobs)) / 2 MiB |

Buckets live in the memory of the server process that answers, and there are no `X-RateLimit-*` headers: a 429
carries `Retry-After`.

## Runtimes

- **Node.js 18, 20, 22 and newer.** Node 18 and 20 use the SDK's own WebSocket client; Node 22+ uses the global
  `WebSocket` (and the SDK's own client to report a refused handshake).
- **Bun** and **Deno** (`npm:rove-sdk`): the global `fetch` and `WebSocket` (on Deno the SDK sends the key as
  `?token=` on the event stream). `verifyWebhook` and the builtin WebSocket use `node:crypto`, `node:http` and
  `node:https`, which both provide. Checked with Bun 1.5 and Deno 2.9 (`--allow-net --allow-env`).
- Not for browsers: an API key is a password, and the API refuses browser requests that carry one.

## Development

```bash
cd sdk/node
npm ci
npm run build            # dist/esm, dist/cjs and their .d.ts
npm test                 # unit tests against an in-process mock HTTP + WebSocket server
npm run typecheck
# end to end against a Rove server you can test on (it launches and removes clients and webhooks):
ROVE_TEST_URL=https://…/api/v1 ROVE_TEST_KEY=rove_… npm run test:live
# … plus the input helpers in a real game (one of that session's accounts; place 1818 by default):
ROVE_TEST_URL=… ROVE_TEST_KEY=… ROVE_TEST_ACCOUNT=<label or user id> npm run test:live
```

## License

Rove's license applies (the [LICENSE](LICENSE) file: the PolyForm Noncommercial License 1.0.0 with an attribution
condition). Commercial use needs a separate licence.
