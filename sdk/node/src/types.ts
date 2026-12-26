// The API's objects, exactly as the server sends them (snake_case, times in
// milliseconds since the Unix epoch). What you pass to the SDK is camelCase;
// what comes back is the API's JSON, typed.

/** What a key may do. */
export type Scope = "read" | "control" | "execute" | "accounts";

/** An API key, as the server describes it (never the secret). */
export interface Key {
  /** 12 hex characters. */
  id: string;
  name: string;
  /** Sorted: read, control, execute, accounts. */
  scopes: Scope[];
  /** When it was made (ms). */
  created: number;
  /** `"rove_<id>_…"`. */
  hint: string;
}

/** `GET /api/v1` (needs no key). */
export interface ApiIndex {
  name: string;
  version: number;
  docs: string;
}

/** The session part of `GET /status`. When the session isn't reachable it is `{linked: false, active: false}`. */
export interface SessionStatus {
  linked: boolean;
  active: boolean;
  /** Every client in the list (when active). */
  clients?: number;
  /** Clients with `ended_at: null` (when active). */
  running?: number;
  /** Running clients a session may have (3 in production). */
  max_clients?: number;
  /** Minutes without use after which the session ends (10 in production). */
  idle_minutes?: number;
}

/** `GET /status`. */
export interface Status {
  key: Key;
  user: { discord_id: string; name: string };
  session: SessionStatus;
  /** `clients`: running clients of the rove-web process that answered; `max_clients`: that machine's cap (20 in production). */
  server: { clients: number; max_clients: number };
}

/** A client's short state. A client being stopped has no state of its own: it shows `status: "leaving"` with `ready` or `starting` until its process exits (up to 6 s). */
export type ClientState = "starting" | "ready" | "rejoining" | "ended" | "failed";

/** A client's longer status text. */
export type ClientStatusText =
  | "rejoining"
  | "error"
  | "ended"
  | "leaving"
  | "saving"
  | "starting"
  | "signing in"
  | "joining"
  | "connecting"
  | "loading"
  | "in game"
  | "sandbox"
  | (string & {});

export interface ClientAccount {
  /** Rove's account id (32 hex). */
  id: string | null;
  user_id: number | null;
  user_name: string | null;
  display_name: string | null;
}

export interface ClientGame {
  place_id: number | null;
  job_id: string | null;
  /** `null` for clients launched through the API, `"Local sandbox"` for sandboxes. */
  name: string | null;
  /** On a private server (launched from the web app or MCP). */
  private: boolean;
}

/** A Rove client: a game client on one of your accounts, or a local sandbox. */
export interface Client {
  /** Per session, from 1, increasing. */
  id: number;
  /** The account's alias, else its display name; `"sandbox"` / `"sandbox N"`. */
  label: string | null;
  sandbox: boolean;
  state: ClientState;
  status: ClientStatusText;
  /** The worker's phase: `""`, `"authenticating"`, `"allocating"`, `"connecting"`, `"connected"`, `"sandbox"`, `"leaving"`... */
  phase: string;
  /** Luau runs in it (false once ended). */
  luau_ready: boolean;
  /** `null` for sandboxes. */
  account: ClientAccount | null;
  game: ClientGame;
  /** ms; reset on each auto-rejoin respawn. */
  started_at: number;
  connected_at: number | null;
  ended_at: number | null;
  /** E.g. "Left the game", "The client exited (code 1)" (redacted). */
  end_reason: string | null;
  /** Set while an auto-rejoin is scheduled. */
  rejoin_at: number | null;
  memory_bytes: number;
  cpu_percent: number;
  ping_ms: number | null;
}

/** A Roblox account saved in Rove (never its cookie). */
export interface Account {
  /** Rove's account id (32 hex). */
  id: string;
  /** First non-empty of alias, display_name, user_name, else `""`. */
  label: string;
  user_id: number;
  user_name: string;
  display_name: string;
  /** `""` when unset. */
  alias: string;
  /** `""` when unset. */
  group: string;
  favorite: boolean;
  status: "valid" | "expired" | (string & {});
}

/** Console line levels (debug lines never leave Rove). */
export type LogLevel = "print" | "warn" | "error" | "result" | "input" | "notice" | "skipped" | (string & {});

/** A line a client printed, as in events and job output. */
export interface OutputLine {
  /** Session-wide, increasing; gaps are normal. */
  seq: number;
  /** ms. */
  ts: number;
  level: LogLevel;
  /** At most 4 KiB, then " …"; redacted. */
  text: string;
  /** > 1: the same line came this many times in a row. It can grow later: the same `seq` is then sent again with a higher `repeat`. */
  repeat?: number;
}

/** A line from `GET /logs`. */
export interface LogLine extends OutputLine {
  client: number;
}

/** `GET /logs` (paging mode). Page with `after = next` until `more` is false; a page can be short, even empty, while `more` is true. */
export interface LogPage {
  lines: LogLine[];
  /** The `after` for the next page. */
  next: number;
  more: boolean;
}

/** `GET /logs?q=` (search mode): newest first, at most 200 hits; `more` is always null. */
export interface LogSearchPage {
  lines: LogLine[];
  more: null;
  search: true;
}

/** A value a script returned: `typeof(v)` and `tostring(v)`. */
export interface LuauValue {
  /** At most 40 bytes. */
  type: string;
  /** At most 4000 bytes. */
  value: string;
}

/** How one client's part of a run went. */
export type RunStatus =
  | "queued"
  | "running"
  | "ok"
  | "error"
  | "not_running"
  | "busy"
  | "failed"
  | "ended"
  | "timeout"
  | "session_ended";

/** One client's part of a job. */
export interface ClientRun {
  client: number;
  /** `running`: sent to a ready client; `queued`: its Luau wasn't ready (it runs once it is; stays `queued` until the result). `ok` / `error`: finished. `not_running`, `busy` (8 queued already), `failed`, `ended`, `timeout` (10 minutes), `session_ended`: it didn't run or the client went away. */
  status: RunStatus;
  /** What it returned (only for `ok`): at most 20. */
  values: LuauValue[];
  /** The compile or runtime error (only for `error`), e.g. `script:2: attempt to index nil with 'x'`. */
  error: string | null;
  /** What the client printed from the start of the run until it finished (not `input`/`result` lines); at most 1000 lines or 256 KiB. */
  output: OutputLine[];
  output_truncated: boolean;
}

/** A run of Luau through `/execute`. Kept 15 minutes after it finishes, in the memory of the server process that ran it. */
export interface Job {
  /** `"job_<16 hex>"`. */
  job: string;
  /** `done` when no client is `queued` or `running`. */
  state: "running" | "done";
  created: number;
  finished: number | null;
  clients: ClientRun[];
}

/** Launch progress (also sent as `batch` events). */
export interface Batch {
  id: string;
  total: number;
  launched: number;
  failed: number;
  done: boolean;
  cancelled: boolean;
  /** The label being launched. */
  current: string;
  /** E.g. "Finding a server with room for everyone…". */
  note: string;
}

/** `POST /clients`. */
export interface LaunchResult {
  /** Batch id (10 hex). */
  batch: string;
  /** How many clients the launch starts (sandbox count or number of accounts). */
  expected: number;
  /** The new clients seen within about 4 s; with several accounts, later ones appear later. */
  clients: Client[];
  note: string;
}

/** `POST /clients/:id/rejoin`. */
export interface RejoinResult {
  batch: string;
  /** The old client's id (it stays in the list, ended). */
  replaces: number;
  /** Whether a job id was used. */
  same_server: boolean;
  clients: Client[];
}

/** `POST /clients/stop` and `POST /clients/:id/stop`. */
export interface StopResult {
  stopping: number[];
}

/** A webhook's last delivery attempt. */
export interface WebhookLastDelivery {
  at: number;
  ok: boolean;
  status: number | null;
  error: string | null;
}

export type WebhookEvent = "client" | "job";

export interface Webhook {
  /** `"wh_<11 hex>"`. */
  id: string;
  url: string;
  events: WebhookEvent[];
  /** `[]` = every client. */
  clients: number[];
  created: number;
  /** Failed attempts in a row (each retry counts). */
  failures: number;
  /** Paused after 50 failed attempts in a row (for good: delete it and make it again). */
  disabled: boolean;
  last_delivery: WebhookLastDelivery | null;
  /** Only in the answer to `create`, only when Rove generated it (`whsec_` + 48 hex). Shown once. */
  secret?: string;
}

/** `GET /webhooks`. */
export interface WebhookList {
  webhooks: Webhook[];
  /** How many a person may have (5). */
  max: number;
}

/** `POST /webhooks/:id/test`. */
export interface WebhookTestResult {
  /** A 2xx came back. */
  delivered: boolean;
  /** The HTTP status, if anything answered. */
  status: number | null;
  /** E.g. "Couldn't connect", "No answer within 10 seconds". */
  error: string | null;
  /** `"dl_<16 hex>"`. */
  delivery: string;
}

export type ClientChange = "added" | "updated" | "ended" | "removed";

/** A webhook delivery body: the same bytes on every retry of one delivery. */
export type WebhookDelivery = ClientWebhookDelivery | JobWebhookDelivery | PingWebhookDelivery;

export interface ClientWebhookDelivery {
  /** `"dl_<16 hex>"` (= the `x-rove-delivery` header). */
  id: string;
  type: "client";
  created: number;
  data: { change: ClientChange; client: Client };
}

export interface JobWebhookDelivery {
  id: string;
  type: "job";
  created: number;
  data: { job: Job };
}

export interface PingWebhookDelivery {
  id: string;
  type: "ping";
  created: number;
  data: { webhook: string };
}

// ---------- the event stream ----------

/** Event kinds a stream can be filtered to. `hello`, `session`, `gap`, `pong` and `closing` always come. */
export type EventKind = "client" | "output" | "job" | "batch";

export interface HelloEvent {
  type: "hello";
  at: number;
  key: Key;
  kinds: EventKind[];
  clients: number[] | null;
}

/** The attach state changed: `ended` (the followed session went away) or `not_linked` (the link vanished while connected). The socket stays open and follows the next session. */
export interface SessionEvent {
  type: "session";
  at: number;
  state: "active" | "ended" | "not_linked";
}

/** Every client, each time a session is attached (connect, reconnect, relink). */
export interface ClientsEvent {
  type: "clients";
  at: number;
  clients: Client[];
}

/** A client's state, status, phase, game, server or end changed (not memory, CPU or ping). */
export interface ClientEvent {
  type: "client";
  at: number;
  change: ClientChange;
  client: Client;
  /** Set by this SDK on changes it worked out after a reconnect (comparing the new snapshot with the last one). */
  replayed?: boolean;
}

/** What a client printed, batched every 250 ms. */
export interface OutputEvent {
  type: "output";
  at: number;
  client: number;
  lines: OutputLine[];
  /** Lines dropped from this batch (at most 500 per batch). */
  dropped?: number;
  /** Set by this SDK on lines it read back from `GET /logs` after a reconnect. */
  replayed?: boolean;
}

/** A run through `/execute` (any of your keys) finished. */
export interface JobEvent {
  type: "job";
  at: number;
  job: Job;
}

export interface BatchEvent {
  type: "batch";
  at: number;
  batch: Batch;
}

/** Events were dropped: the server's feed lagged, or (with `dropped`) this SDK's own buffer of an async iterator overflowed. */
export interface GapEvent {
  type: "gap";
  at: number;
  /** Only on gaps made by this SDK: how many events it dropped. */
  dropped?: number;
}

export interface PongEvent {
  type: "pong";
  at: number;
}

/** The server is about to close the socket (`revoked`: the key was revoked). */
export interface ClosingEvent {
  type: "closing";
  at: number;
  reason: "revoked" | (string & {});
}

export type RoveEvent =
  | HelloEvent
  | SessionEvent
  | ClientsEvent
  | ClientEvent
  | OutputEvent
  | JobEvent
  | BatchEvent
  | GapEvent
  | PongEvent
  | ClosingEvent;

export type RoveEventType = RoveEvent["type"];

/** The event of a given `type`. */
export type EventOf<T extends RoveEventType> = Extract<RoveEvent, { type: T }>;
