# rove-sdk for Python

The Python SDK for the [Rove API](https://docs.rove.wtf/rove-api): start and stop Rove clients, run Luau in them,
read their output, follow everything live over the event stream, receive webhooks, and control the player
(keys, WASD movement, jumping, walking, turning, clicks and taps).

- Sync (`Rove`) and asyncio (`AsyncRove`) clients with the same methods.
- Typed models for every answer, typed errors, automatic retries that never repeat a launch or a run.
- An event stream client (its own RFC 6455 WebSocket) that reconnects, and fills in what it missed.
- `verify_webhook()` for signed deliveries.
- A `rove-sdk` command line.
- No dependencies. Python 3.9 or later.

```python
from rove import Rove

rove = Rove()                                         # the key comes from $ROVE_API_KEY
rove.clients.launch(sandbox=True, wait=True)           # a Luau sandbox, no Roblox account needed
job = rove.execute('print("hi")\nreturn 6 * 7')
print(job.clients[0].value)                           # 42
```

## Install

```bash
pip install rove-sdk
```

Releases go to PyPI as `rove-sdk` (from `sdk-python-v*` tags). Before the first one, or for the latest code,
install from the repository:

```bash
pip install "git+https://github.com/alexkkork/rove.git#subdirectory=sdk/python"
# or from a checkout
pip install ./sdk/python
```

You import it as `rove`.

## Get a key

Open [play.rove.wtf](https://play.rove.wtf), sign in with Discord, then **Settings → API keys → new key**. Pick
the scopes the key needs:

| Scope | Lets the key |
|---|---|
| `read` | status, clients, logs, the event stream, webhooks |
| `control` | launch, rejoin, stop and remove clients |
| `execute` | run Luau (and the input helpers, which run Luau) |
| `accounts` | list your Roblox accounts (names and ids, never sign-ins) |

A key acts on **the Rove session your Discord account is signed in to** on play.rove.wtf. Treat it as a
password: keep it in an environment variable, never in a web page or a repository.

```bash
export ROVE_API_KEY="rove_…"
```

## Quick start

```python
from rove import Rove

with Rove() as rove:
    status = rove.status()
    print(status.user.name, status.session.running, "of", status.session.max_clients, "clients running")

    # Join a game with the account you named "Main" in Rove, and wait until it's in.
    launch = rove.clients.launch(1818, account="Main", wait=True)
    me = rove.client(launch.clients[0])

    # Run Luau and read the result.
    run = me.execute('local P = game:GetService("Players")\nreturn #P:GetPlayers(), P.LocalPlayer.Name')
    print(run.status, run.python_values)               # ok [6, 'builder_ana']

    # Play.
    me.move("forward", seconds=2)
    me.jump()

    # Everything a client printed, page by page.
    for line in rove.logs.iter(me.id):
        print(line.level, line.text)

    me.stop()
```

The same with asyncio:

```python
import asyncio
from rove import AsyncRove

async def main():
    async with AsyncRove() as rove:
        await rove.clients.launch(sandbox=True, wait=True)
        job = await rove.execute("return game.PlaceId")
        print(job.clients[0].value)

asyncio.run(main())
```

## Configuration

```python
Rove(
    api_key=None,          # default: $ROVE_API_KEY, then $ROVE_KEY
    base_url=None,         # default: $ROVE_API_URL, then $ROVE_BASE_URL, or https://api.rove.wtf/api/v1
                           # (a bare origin such as https://api.rove.wtf gets /api/v1 added)
    timeout=30.0,          # seconds per request (requests that the server holds, like execute, get more)
    max_retries=3,         # retries for requests that are safe to repeat (see "Errors and retries")
    retry_max_wait=60.0,   # the longest Retry-After the SDK waits out by itself
    user_agent=None,       # added after "rove-sdk-python/1.0.0 (Python 3.12; Linux)"
    ssl_context=None,      # a custom ssl.SSLContext (certificates are always verified by default)
    headers=None,          # extra headers on every request
    mcp_url=None,          # default: /mcp next to /api/v1
)
```

`AsyncRove` takes the same arguments. Both are safe to share: `Rove` across threads, `AsyncRove` across tasks.
Close them (or use `with` / `async with`) to close kept-alive connections. The SDK connects to the API directly:
it doesn't read `HTTP_PROXY` / `HTTPS_PROXY`, and it never follows a redirect (the key would go along), so give
`base_url` as `https://`, not `http://`.

## Reference

Every method below exists on `Rove` (blocking) and on `AsyncRove` (awaited, async iterators where it says
`Iterator`). Wherever a client is expected you can pass its id, a `Client`, or a client handle.

### Status

| Method | Returns |
|---|---|
| `rove.status()` | `Status`: `key` (id, name, scopes, hint), `user` (discord_id, name), `session` (`linked`, `active`, `clients`, `running`, `max_clients`, `idle_minutes`), `server` (`clients`, `max_clients`) |
| `rove.index()` | `ApiIndex` (`GET /api/v1`, no key needed) |

`status()` never fails because the session is gone: then `session.linked` and `session.active` are False.
`server` counts only the server process that answered.

### Clients: `rove.clients`

| Method | Returns |
|---|---|
| `list()` | `list[Client]` (ended clients stay until removed) |
| `get(client)` | `Client` |
| `launch(place_id=None, *, account=None, accounts=None, sandbox=None, job_id=None, private_link=None, server_mode=None, stagger_seconds=None, options=None, wait=False, wait_timeout=180, minutes=None, endless=None, auto_rejoin=None, physics=None, lightweight=None, lua_memory_mib=None)` | `LaunchResult`: `batch`, `expected`, `clients`, `note` |
| `sandbox(count=1, *, wait=False, **options)` | `LaunchResult` |
| `stop(client)` / `stop([ids])` / `stop("all")` | `list[int]`: the ids stopping |
| `stop_all(*, missing_ok=True)` | `list[int]` (`[]` when nothing runs, instead of 409 `no_clients`). Also stops clients waiting to auto-rejoin, which the server's `"all"` leaves out (so they don't come back seconds later); `stop("all")` is the same call |
| `rejoin(client, *, same_server=True)` | `RejoinResult`: `batch`, `replaces`, `same_server`, `clients` / `client` |
| `remove(client)` | `None` (only ended clients; 409 `client_running` otherwise) |
| `remove_ended()` | `list[int]` |
| `wait(client, until="ready", *, timeout=120, poll_interval=1)` | `Client` once `until` (a state, states, or a predicate) matches |
| `wait_ready(client, *, timeout=120)` | `Client` once Luau runs in it |

Launching:

- **A game**: `launch(place_id, account="Main")` or `accounts=["Main", "Alt", 123456789]`. An account is named by
  its alias, display name, user name or Rove account id (any case, a leading `@` is fine), or by its Roblox user
  id. Up to 20 accounts; `stagger_seconds` (0-60) is the pause between them; `server_mode` is `any`, `same`
  (everyone on one server) or `spread` (a server each).
- **A server**: add `job_id="8-4-4-4-12 hex"`.
- **A private server**: `private_link="https://www.roblox.com/share?code=…&type=Server"`. The REST launch can't
  carry a private-server link, so the SDK sends this one through Rove's MCP endpoint (`join_game`, same key, same
  limits); it uses your saved launch settings, so `options` can't be combined with it.
- **Sandboxes**: `sandbox=True` or a count. A sandbox is the Luau VM with a fixture world, no Roblox connection;
  ready in a second or two.
- **Options** (`minutes` 1-60, `endless`, `auto_rejoin`, `physics`, `lightweight`, `lua_memory_mib` 8-512) default
  to your saved launch settings in Rove (out of the box: endless, physics on, auto-rejoin on, 64 MiB). Pass them
  as keywords, a dict, or `LaunchOptions(...)`. Sandboxes never auto-rejoin.
- `wait=True` waits until every client of the launch is ready (or gone) and returns them.

The SDK checks a launch's arguments before sending it, because the server spends a launch token (5 in a burst,
one every 5 s) even on a request it then rejects.

A `Client` has `id`, `label`, `sandbox`, `state` (`starting`, `ready`, `rejoining`, `ended`, `failed`), `status`
(`joining`, `in game`, `leaving`, `sandbox`...), `phase`, `luau_ready`, `account`, `game` (`place_id`, `job_id`,
`name`, `private`), `started_at`, `connected_at`, `ended_at`, `end_reason`, `rejoin_at`, `memory_bytes`,
`cpu_percent`, `ping_ms`, and the helpers `running`, `ready`, `ended`, `leaving`. A client you stop keeps its
state for up to 6 seconds with `status == "leaving"` (`wait_ready` doesn't count it as ready). A rejoin makes a
**new** client; the old one stays in the list, ended.

### Client handles: `rove.client(id)`

A handle makes no request by itself. It has `get()`, `stop()`, `rejoin()`, `remove()`, `wait()`, `wait_ready()`,
`execute(source)` (returns that client's `ClientRun`), `eval(source)` (its first returned value as Python, raises
on errors), `logs()`, `follow_logs()`, `events()` and every [input helper](#input-helpers).

### Running Luau

```python
job = rove.execute(source, clients="all", *, wait=True, timeout=60.0, raise_on_error=False, poll_interval=1.0)
```

- `clients`: `"all"` (every client not ended), an id, or a list of up to 50 ids.
- `wait=True`: returns when every client finished, waiting up to `timeout` seconds (None: as long as it takes;
  Rove gives up on a client after 10 minutes). The SDK holds the first request up to 60 s, then polls
  `GET /jobs/:id`. If the job is still running after `timeout`, `JobTimeoutError` carries it (`err.job`); keep
  waiting with `rove.jobs.wait(err.job)`.
- `wait=False`: returns the job at once (`state == "running"`).
- `raise_on_error=True`: raises `JobError` unless every client returned `ok` (`err.failures`).
- Size: a script may be up to 1 MiB, but Rove escapes it into a small wrapper before sending it to the client and
  that has to fit in 1 MiB too, so a script very close to the limit can still be refused (`RejectedError`, "Scripts
  are limited to 1 MiB"). A request whose JSON is over 2 MiB (quotes, backslashes and control characters grow when
  encoded) is refused by the SDK before it is sent.

A `Job` has `id`, `state` (`running` / `done`), `created`, `finished`, `clients` (`ClientRun` each), and `done`,
`ok`, `failures`, `run_for(client)`, `raise_for_errors()`. A `ClientRun` has `client`, `status`, `values`
(`ReturnValue(type, value)`: `typeof` and `tostring`, at most 20, each cut to 4000 bytes), `error` (positions
are `script:<line>:`), `output` (what that client printed during the run: `LogLine`s, at most 1000 lines /
256 KiB, then `output_truncated`), and `value` / `python_values` (`nil`, booleans, numbers and strings as
Python; other types stay text). Lines over a client's console rate (500 a second) never reach a job's output.

`rove.jobs.get(job_id)` and `rove.jobs.wait(job, *, timeout=60, poll_interval=1, raise_on_error=False)` read a
job later. Results are kept 15 minutes after a job finishes, by the server process that ran it.

### Logs: `rove.logs`

| Method | Returns |
|---|---|
| `list(client=None, *, after=None, limit=None)` | `LogPage`: `lines`, `next`, `more` |
| `iter(client=None, *, after=0, page_size=1000, levels=None)` | `Iterator[LogLine]`: every page |
| `tail(client=None, n=50)` | `list[LogLine]`: the newest n |
| `follow(client=None, *, after=None, tail=0, poll_interval=1, levels=None, timeout=None)` | `Iterator[LogLine]`: new lines as they come |
| `search(query, client=None, *, before=None, limit=None)` | `LogPage` with `search=True`, newest first |
| `search_iter(query, client=None, *, max_pages=None)` | `Iterator[LogLine]`: every hit |

A `LogLine` has `seq` (session-wide, increasing, with gaps), `client`, `ts` (ms), `level` (`print`, `warn`,
`error`, `result`, `input`, `notice`, `skipped`), `text` (4 KiB at most) and `repeat` (the same line this many
times in a row; it can grow later under the same `seq`). Paging reads the newest 5000 lines of the session
(each client keeps its newest 2000); always page with `after=page.next` until `more` is False, because a page
can be short, even empty, while `more` is True (`iter` does this). Search covers a session's whole history,
at most 200 hits a page, and never says `more`: `search_iter` asks again with `before` until a page is empty.
`levels` filters on your side; the API has no level filter. Seq numbers belong to a session: when a new
sign-in on play.rove.wtf links a new session, they start again at 1, so an `after` from the old session hides the
new session's first lines (start a new `follow()`; the event stream notices this by itself).

### Accounts: `rove.accounts`

`list()` → `list[Account]` (`id`, `label`, `user_id`, `user_name`, `display_name`, `alias`, `group`, `favorite`,
`status`, `expired`). `get(name)` → the account a launch naming `name` would use (same matching rules as the
server). Accounts are added on play.rove.wtf, never through the API. Needs the `accounts` scope.

### Webhooks: `rove.webhooks`

| Method | Returns |
|---|---|
| `list()` | `WebhookList` (iterable, `.max` = 5) |
| `get(webhook_id)` | `Webhook` |
| `create(url, *, events=None, clients=None, secret=None)` | `Webhook` (`secret` set only when Rove generated it) |
| `remove(webhook)` | `None` |
| `test(webhook)` | `WebhookTestResult`: `delivered`, `status`, `error`, `delivery` |

See [Webhooks](#webhooks) for receiving them.

### MCP: `rove.mcp`

Rove's [MCP server](https://docs.rove.wtf/mcp) with the same key: `list_tools()`, `call_tool(name, arguments,
*, raise_on_error=True)` → `MCPToolResult` (`text`, `data`, `is_error`, `task_id`), `initialize()`, `request(method,
params)`. It has tools the REST API doesn't, such as `list_servers`, `join_friend`, `read_gui` and `get_tree`.

## Errors and retries

Every error is a `RoveError` with `status` (HTTP status or None), `code` (the API's error code or None),
`message` and `request_id` (when a proxy adds `x-request-id`; Rove itself sends none).

| Class | When |
|---|---|
| `BadRequestError` | 400 `bad_request` (also the router's plain-text 400s) |
| `AuthenticationError` | 401 `unauthorized`: no key, or not a valid one |
| `PermissionDeniedError` | 403 `missing_scope` (`err.scope` names it) |
| `NotFoundError` | 404 `not_found`, `client_not_found`, `account_not_found`, `job_not_found`, `webhook_not_found` |
| `ConflictError` | 409 `no_clients`, `client_running`, `limit_reached` |
| `SessionError` → `NotLinkedError`, `SessionEndedError` | 409 `not_linked` / `session_ended`: no live session (below) |
| `PayloadTooLargeError` | 413 `too_large` (scripts over 1 MiB; bodies over 2 MiB) |
| `RejectedError` | 422 `rejected`: a client cap, an expired account, a sandbox rejoin... |
| `RateLimitError` | 429 `rate_limited`, with `retry_after` seconds |
| `ServerError` | 5xx: `internal`, `not_available`, `disabled`, or a proxy's answer |
| `RoveConnectionError` | couldn't connect, or the connection broke (`may_have_reached_server`) |
| `RequestTimeoutError` | a request timed out (a `RoveConnectionError` and a `RoveTimeoutError`) |
| `JobTimeoutError`, `WaitTimeoutError` | a wait ran out (`err.job` / `err.client`) |
| `JobError` | `raise_on_error=True` and a client didn't return `ok` |
| `ClientEndedError` | a client ended while you waited for it |
| `EventStreamError` | the event stream broke the WebSocket protocol, or ran out of reconnects |
| `WebhookVerificationError` | a delivery failed verification |
| `InputError` | an input helper couldn't do it (no character, no such key or GUI object) |
| `MCPError` | a JSON-RPC error or a failed tool from `/mcp` |
| `APIError` (the base class) | any other answer that isn't a success: a redirect, a page that isn't JSON (is `base_url` right?) |

The SDK retries by itself, with exponential backoff and jitter, up to `max_retries` times:

- **429** on any request, after `Retry-After` (every limit is checked before anything happens), unless it's
  longer than `retry_max_wait` (the wrong-key lockout asks for up to 300 s);
- **503 `disabled`** on any request (refused before anything happens);
- other **5xx** and **broken connections** only on requests that are safe to repeat: reads, `DELETE`s and stops;
- **connection failures before the request was sent** on any request.

A launch, a rejoin, a run, a webhook creation or test is never sent twice once it may have reached the server:
then you get `RoveConnectionError` with `may_have_reached_server=True`, and can check with `clients.list()` or
the event stream.

```python
from rove import NotFoundError, Rove, RateLimitError, RejectedError, SessionError

try:
    rove.clients.launch(1818, accounts=["Main", "Alt"])
except SessionError:
    print("Open play.rove.wtf signed in with Discord; the key works again with the new session.")
except NotFoundError as err:
    print(err.message)                            # You have no account called "Main"
except RejectedError as err:
    print("Rove said no:", err.message)          # e.g. "Rove on the web runs up to 3 clients per visitor"
except RateLimitError as err:
    print(f"slow down, try again in {err.retry_after} s")
```

**The session.** A key acts on the session your Discord account linked last. It ends after 10 minutes with no
use (API calls that reach it, an open event stream, or an open play.rove.wtf tab; `GET /jobs/:id` and the
webhook routes don't count), and its clients stop. The first request after that gets `SessionEndedError`; later
ones `NotLinkedError`, until play.rove.wtf links a new session. The key keeps working with the new one.

## Events

`rove.events(kinds=None, clients=None, **options)` is the event stream (`GET /api/v1/events`, a WebSocket). It
connects when you start reading it.

```python
with rove.events(kinds=["client", "job"]) as stream:
    for event in stream:
        if event.type == "client" and event.change == "ended":
            print(f"client {event.client.id} ended: {event.client.end_reason}")
        elif event.type == "job":
            print("run finished:", [run.status for run in event.job.clients])
```

Callbacks, in the same thread or in the background:

```python
stream = rove.events()

@stream.on("output")
def printed(event):
    for line in event.lines:
        print(event.client, line.text)

stream.on("*", lambda event: None)       # every event
stream.start()                           # a daemon thread (stream.run() blocks instead)
...
stream.close()
```

asyncio:

```python
async with arove.events(kinds=["job"]) as stream:
    async for event in stream:
        ...
# or: stream.on("job", async_or_sync_handler); task = stream.start(); ...; await stream.close()
```

Also `stream.next_event(timeout=None)` (None when the timeout passes), `stream.wait(predicate, timeout)`,
`stream.ping()`, `stream.connected`, `stream.hello`, `stream.known_clients`, `stream.finished`.

| `type` | Class | Fields |
|---|---|---|
| `hello` | `HelloEvent` | `key`, `kinds`, `clients` (the filters the server applied) |
| `session` | `SessionEvent` | `state`: `active`, `ended`, `not_linked` |
| `clients` | `ClientsEvent` | `clients`: a snapshot, on every (re)connect |
| `client` | `ClientEvent` | `change` (`added`, `updated`, `ended`, `removed`), `client`, `resynced` |
| `output` | `OutputEvent` | `client`, `lines`, `dropped`, `backfilled` |
| `job` | `JobEvent` | `job` |
| `batch` | `BatchEvent` | `batch`: launch progress (`total`, `launched`, `failed`, `done`, `current`, `note`) |
| `gap` | `GapEvent` | events were dropped because the socket fell behind |
| `pong` | `PongEvent` | the answer to your `stream.ping()` |
| `closing` | `ClosingEvent` | `reason`: `revoked` (the key was revoked; the stream ends) |
| `connected` | `ConnectedEvent` | SDK event: a connection is up (`reconnect`, `attempt`) |
| `disconnected` | `DisconnectedEvent` | SDK event: it ended (`code`, `error`, `will_reconnect`, `delay`) |

Anything new from the server arrives as `UnknownEvent` (see `raw`). `kinds` filters to `client`, `output`,
`job`, `batch` (`hello`, `session`, `gap`, `pong`, `closing` always come); `clients` filters client, output and
job events to those client ids. Every event has `type`, `at` (ms) and `raw`.

**Reconnects and missed events.** The protocol has no event ids and no resume, so the SDK reconnects (1 s, 2 s,
4 s... up to `max_reconnect_delay`, with jitter; `Retry-After` on the 4th socket's 429) and then fills in:

- `client` changes you missed, worked out from the fresh `clients` snapshot (`resynced=True`);
- output you missed, read back from `GET /logs?after=<the last seq seen>` (`backfilled=True`; before the first
  line, everything printed since the stream started), skipping lines you already got. Output lines can come again
  with the same `seq` and a higher `repeat`: upsert by `seq`.

The socket also follows your Discord account to a new session by itself (a new sign-in on play.rove.wtf): a
second `clients` snapshot arrives on the same connection, and that session's seq numbers and client ids start
again at 1. The SDK tells lines apart by `seq` and timestamp, so none of the new session's lines are taken for ones
already seen, and with `resync_clients` it reports the switch as `removed` for every old client and `added` for
every new one (`resynced=True`), never as an `updated` client 1 that is really another client.

It doesn't reconnect after a 401, 403, 400 or any other refusal that won't change by itself (a redirect, a
404...; raised to you), a 409 `not_linked` (raised, unless `retry_not_linked=True`), a TLS certificate that fails
verification, or `closing`. Options: `reconnect=True`, `max_reconnect_attempts=None`,
`reconnect_delay=1.0`, `max_reconnect_delay=30.0`, `ping_interval=30.0` (a `{"type":"ping"}` that also keeps
the session alive), `idle_timeout=60.0` (silence that counts as a dead connection; the server pings every 20 s),
`backfill_output=True`, `resync_clients=True`, `connection_events=True`, `max_message_size`.

Rove closes sockets without a close code: `DisconnectedEvent.code` is 1005 for a closed socket and 1006 for a
dropped one. At most 3 sockets per person; an open socket keeps the session alive. Job events (from any of your
keys) come only from the server process that ran the job.

## Webhooks

```python
hook = rove.webhooks.create("https://example.com/rove-hook", events=["client", "job"])
print(hook.secret)                         # shown once: keep it
rove.webhooks.test(hook)                   # sends a "ping" now
```

Deliveries are `POST`s with `x-rove-event`, `x-rove-delivery` (the same on every retry), `x-rove-timestamp`
(Unix seconds, new on every attempt) and `x-rove-signature: v1=<hex HMAC-SHA256(secret, "<timestamp>.<raw
body>")>`. Check them over the **raw** body:

```python
from rove import verify_webhook, WebhookVerificationError

def handle(raw_body: bytes, headers, secret: str):
    try:
        delivery = verify_webhook(raw_body, headers, secret)     # tolerance=300 s by default
    except WebhookVerificationError:
        return 400
    if delivery.type == "client":
        print(delivery.change, delivery.client.id, delivery.client.state)
    elif delivery.type == "job":
        print(delivery.job.id, [run.status for run in delivery.job.clients])
    return 200
```

`verify_webhook` compares in constant time, refuses timestamps more than `tolerance` seconds from now (the
server itself enforces none), checks that `x-rove-event` and `x-rove-delivery` match the body, and returns a
`WebhookDelivery` (`id`, `type`, `created`, `timestamp`, `change`, `client`, `job`, `webhook`, `data`). `headers`
can be any mapping or list of pairs. `sign_webhook(secret, timestamp, body)` makes a signature, for tests.

Good to know: answer with a 2xx within 10 s; Rove retries after 5 s, 30 s, 2 min and 10 min, and pauses a
webhook after 50 failed **attempts** in a row (retries count, so about 10 undeliverable events), so make sure
your receiver is up. Addresses must be public `https`. `client` deliveries come from a poll every 3 seconds:
clients that existed before the webhook get no `added`, and quick changes merge (a client that ends and is
removed quickly may only send `removed`). Webhooks belong to your Discord account, not the key, and never keep
a session alive. Up to 5 webhooks. [`examples/webhook_receiver.py`](examples/webhook_receiver.py) is a complete
receiver.

## Input helpers

Scripted player control, for the people who asked for "keyboard events, taps and clicks and moving the
character with WASD". Each helper runs one short Luau script in the client through `POST /execute` (so it needs
the `execute` scope and takes a run token: 1 a second, bursts of 10), and returns what happened in the game.

```python
me = rove.client(3)

me.press_key("E")                          # down, 0.1 s, up (or several: ["LeftShift", "W"])
me.hold_key("W"); me.release_key("W")      # keys stay down between calls
me.release_all()                           # every held key and mouse button
moved = me.move("forward", seconds=2)      # W for 2 s; also back, left, right, forward-left..., or "WD"
print(moved.start, moved.finish, moved.horizontal, moved.died)
jump = me.jump()                           # Space; jump.states == ["Jumping", "Freefall", "Landed", ...]
walk = me.walk_to((10, 3, -40))            # Humanoid:MoveTo until it arrives, stalls or times out
me.look_at((0, 5, 0))                      # camera and character face the point, so W walks there
me.turn(90)                                # 90 degrees to the right
me.click(400, 300)                         # a click at a screen point (and the GUI button there)
me.tap(400, 300)                           # a touch tap
me.click_gui("MainMenu.Frame.PlayButton")  # a GUI object by its path from PlayerGui
state = me.character()                     # position, look, velocity, health, Humanoid state...
```

| Helper | Returns |
|---|---|
| `press_key(key, duration=0.1)`, `hold_key(key)`, `release_key(key)`, `release_all()` | `KeyResult`: `keys`, `held` |
| `move(direction="forward", seconds=1.0, *, keys=None)` | `MoveResult`: `start`, `finish`, `distance`, `horizontal`, `move_direction`, `died`, `moved` |
| `jump(*, hold=0.15, observe=1.0, use_key=True)` | `JumpResult`: `jumped`, `states`, `rise` |
| `walk_to(target, *, timeout=20, tolerance=2, stuck_after=4)` | `WalkResult`: `reached`, `stuck`, `died`, `timed_out`, `distance`, `finish` |
| `look_at(target, *, camera=True, turn_character=True)`, `turn(degrees, ...)` | `LookResult`: `direction`, `camera_look`, `character_look` |
| `click(x, y, *, button="left", hold=0.05, gui=True)`, `tap(x, y, ...)` | `ClickResult`: `target`, `via`, `fired`, `visible` |
| `click_gui(path, *, button="left", hold=0.05, wait=0)`, `tap_gui(path, ...)` | `ClickResult` |
| `character()` | `CharacterState` |

Keys are `Enum.KeyCode` names; `"w"`, `"space"`, `"enter"`, `"shift"`, `"1"` and the like are translated.
Positions are `(x, y, z)` tuples, `Vector3`s or anything with `x`/`y`/`z`. Screen points are pixels with the top
bar included (`UserInputService:GetMouseLocation()` coordinates). GUI paths start at the LocalPlayer's
`PlayerGui` unless they begin with `game`, `PlayerGui`, `LocalPlayer`, `Players` or `CoreGui`; pass a list for
names with dots. A failure in the client (no character, no such key or GUI object) raises `InputError`.

How they work in Rove (checked against the engine's input code and in a live game, place 1818):

- Keys go through `VirtualInputManager:SendKeyEvent`, so `UserInputService`, `ContextActionService` and the
  character's movement see them like a real keyboard: WASD walks relative to the camera, Space jumps.
- `walk_to` re-issues `Humanoid:MoveTo` past Roblox's 8-second limit and decides arrival by distance as well,
  because Rove's movement predictor stops at the goal without firing `MoveToFinished(true)`.
- `look_at` and `turn` set the camera (keeping its distance and pitch) and the character's facing; Rove's camera
  keeps what you set, so the next `move("forward")` goes that way.
- Walking happens in the client, as for a player; the server then has to take the client's word for where the
  character is (Roblox network ownership). When it doesn't, Rove follows the server's position for the character,
  so a character can walk and then be put back where it was, often its spawn point (we saw this in some test joins
  of Crossroads; the keys still reached the game and `Humanoid.MoveDirection` was right). `MoveResult` and
  `WalkResult` describe the walk itself; call `character()` afterwards if you need to know where it ended up.
- Clicks and taps send real `VirtualInputManager` mouse or touch input (UserInputService sees it), but Rove's
  engine doesn't hit-test synthetic mouse or touch input against GUI buttons. So for the GUI object clicked
  (the one at the point, or the one named by path) the SDK also fires what the engine didn't: `InputBegan` and
  `InputEnded` with the press's `InputObject`, `MouseButton1Down/Up`, `MouseButton1Click` and `Activated`,
  the way Rove's own GUI click does (`ClickResult.via == "signals"`; `"input"` if the engine handled it). These
  run the game's Lua handlers; engine-side effects of a real click (a TextBox taking focus, a button's
  `Selected` state) don't happen.
- Everything runs in the client: anything a game's anti-cheat would notice about real input, it can notice
  here too. Use alts.

## Command line

`pip install` adds `rove-sdk` (also `python -m rove`). It reads `ROVE_API_KEY` and `ROVE_API_URL` (or `ROVE_BASE_URL`).

```bash
rove-sdk status
rove-sdk clients                                   # list; also: get, stop (ids or all), rejoin, remove (ids or ended), wait
rove-sdk launch --sandbox --wait
rove-sdk launch --place 1818 --account Main --account Alt --server-mode same --no-auto-rejoin
rove-sdk launch --place 1818 --account Main --private-link "https://www.roblox.com/share?code=…&type=Server"
rove-sdk exec script.luau --clients 1,2            # or: echo 'return game.PlaceId' | rove-sdk exec -   /  -e CODE
rove-sdk jobs wait job_0123456789abcdef
rove-sdk logs --client 1 --follow                  # --limit N, --after SEQ, --search TEXT, --levels warn,error
rove-sdk events --kinds client,job                 # JSON lines, reconnecting
rove-sdk webhooks create https://example.com/hook --events job
rove-sdk webhooks test wh_0123456789a
rove-sdk accounts
rove-sdk input 1 move forward 2                    # press KEY, hold, release, jump, walk-to X Y Z, look-at, turn, click X Y, tap, click-gui PATH, character
```

Add `--json` (before the command) for JSON output. Exit codes: 0 ok, 1 an API or script error, 2 bad usage, 130 Ctrl-C.

## Examples

- [`examples/farm_bot.py`](examples/farm_bot.py): launch clients, run a script in each as it becomes ready,
  relaunch the ones that end, watch the event stream with automatic recovery.
- [`examples/webhook_receiver.py`](examples/webhook_receiver.py): verify signatures, skip retried duplicates.
- [`examples/discord_bot.py`](examples/discord_bot.py): a `!command` handler (`!status`, `!launch`, `!run`,
  `!stop`, `!logs`, `!jump`...) to wire into any Discord library. Let it answer only you: whoever can send it
  commands launches with your accounts and runs any Luau in them.
- [`examples/player_control.py`](examples/player_control.py): walk a square, jump, walk back, turn.

## Limits

| What | Limit |
|---|---|
| Requests per key / per person | 10 a second, bursts of 30 / 20 a second, bursts of 60 |
| Launches and rejoins | one every 5 s, bursts of 5 (spent even by a launch that is then rejected) |
| Luau runs | 1 a second, bursts of 10; 20 running at once |
| Webhook changes / tests | one every 10 s, bursts of 20 / one every 5 s, bursts of 3 |
| Event sockets | 3 per person (the 4th waits 30 s) |
| Wrong keys | 20 per address in 5 minutes, then every request from it waits (even valid keys) |
| Clients | 3 running per session; 20 per server machine |

Limits are counted by the server process that answers.

## Development

```bash
cd sdk/python
python -m venv .venv && .venv/bin/pip install -e . pytest
.venv/bin/python -m pytest                     # unit tests: an in-process mock API, no network
ROVE_TEST_URL=https://api.rove.wtf/api/v1 ROVE_TEST_KEY=rove_… .venv/bin/python -m pytest tests/test_live.py
ROVE_TEST_ACCOUNT=Main ROVE_TEST_PLACE=1818 ... tests/test_live_game.py   # also joins a real game
python -m build                                # wheel and sdist
```

The live tests use your own key and session: they start sandbox clients (`test_live_game.py` also joins the game
with the account you name), make webhooks, and remove everything again. Their webhook checks point at a local
`http://127.0.0.1` receiver, which Rove's public server refuses (webhooks go to public `https` addresses only), so
they are skipped there. Stop any clients you need first: a session runs at most 3.

## License

The [Rove License](LICENSE) (PolyForm Noncommercial 1.0.0 with attribution). Anything you share that uses this
SDK must credit: **Based on Rove by alexkkork - https://github.com/alexkkork/rove**. Commercial use needs a
separate licence (alex@rove.wtf).
