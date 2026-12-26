// A farm bot: keeps one Rove client per account (or a few sandboxes) running,
// starts a script in each as soon as it is ready, prints what they say, and
// recovers by itself: clients that end are launched again (with backoff), a
// client Rove rejoins gets its script again, and a session that ends is waited
// out until play.rove.wtf links a new one.
//
//   ROVE_API_KEY=rove_... node examples/farm-bot.mjs --place 1818 --accounts Main,123456789 [--script farm.luau]
//   ROVE_API_KEY=rove_... node examples/farm-bot.mjs --sandbox 2
//
// Ctrl-C stops the bot's clients and exits. Scopes: read, control, execute
// (and accounts, to look up account names).
import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { NotLinkedError, RateLimitError, RejectedError, Rove, SessionEndedError, matchAccount } from "rove-sdk";

const args = parseArgs(process.argv.slice(2));
const rove = new Rove({ userAgent: "farm-bot-example/1.0" });

// Runs once in each client when it gets ready. A farm loop should start in
// the background and return at once: a run is followed until it returns.
const SCRIPT = args.script
  ? readFileSync(args.script, "utf8")
  : `
local Players = game:GetService("Players")
local me = Players.LocalPlayer
if getgenv().FarmBotLoop then return "already farming" end
getgenv().FarmBotLoop = true
task.spawn(function()
  while getgenv().FarmBotLoop do
    -- Farm here: collect, click, walk...
    print(string.format("[farm] %s is here with %d players", me and me.Name or "sandbox", #Players:GetPlayers()))
    task.wait(30)
  end
end)
return game.PlaceId, game.JobId`;

/** What should be running: one slot per account, or per sandbox. */
const slots = [];
let paused = false;
let stopping = false;

const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);

async function main() {
  const status = await rove.status();
  if (!status.session.active) throw new Error("Your Rove session isn't active: open play.rove.wtf and sign in with Discord first.");
  log(`signed in as ${status.user.name}; ${status.session.running}/${status.session.max_clients} clients running`);

  if (args.sandbox) {
    for (let i = 0; i < Number(args.sandbox); i++) slots.push({ name: `sandbox ${i + 1}`, sandbox: true });
  } else {
    if (!args.place || !args.accounts) usage();
    const accounts = await rove.accounts.list();
    for (const name of String(args.accounts).split(",")) {
      const a = matchAccount(accounts, name.trim());
      if (a.status !== "valid") throw new Error(`${a.label} needs signing in again on play.rove.wtf`);
      slots.push({ name: a.label || a.user_name, userId: a.user_id });
    }
  }
  for (const s of slots) Object.assign(s, { clientId: undefined, scripted: false, restarts: 0, timer: undefined });

  const stream = rove.events.connect({ kinds: ["client", "output"] });
  stream.on("reconnecting", ({ attempt, delay, error }) => log(`event stream: reconnecting (${attempt}) in ${Math.round(delay)} ms${error ? `: ${error.message}` : ""}`));
  stream.on("session", (e) => {
    if (e.state !== "active") onSessionLost(`the session is ${e.state}`);
  });
  stream.on("clients", (e) => {
    // A snapshot after (re)connecting: catch up with what happened meanwhile.
    for (const c of e.clients) onClient(c);
    if (paused) void resume();
  });
  stream.on("client", (e) => onClient(e.client, e.change));
  stream.on("output", (e) => {
    const slot = slots.find((s) => s.clientId === e.client);
    if (slot) for (const l of e.lines) log(`[${slot.name}] ${l.level === "print" ? "" : l.level + ": "}${l.text}`);
  });
  stream.on("close", ({ error }) => {
    if (!stopping) {
      log(`event stream closed for good: ${error?.message ?? "?"}`);
      process.exitCode = 1;
      void shutdown();
    }
  });
  await stream.ready;

  for (const s of slots) await launch(s);

  const quit = () => void shutdown(stream);
  process.once("SIGINT", quit);
  process.once("SIGTERM", quit);
}

function onClient(c, change) {
  const slot = slots.find((s) => s.clientId === c.id);
  if (!slot) return;
  if (change === "removed" || c.state === "ended" || c.state === "failed") {
    if (stopping) return;
    log(`${slot.name}: client ${c.id} ${c.state}${c.end_reason ? ` (${c.end_reason})` : ""}`);
    slot.clientId = undefined;
    slot.scripted = false;
    if (change !== "removed") void rove.clients.remove(c.id).catch(() => {}); // keep the list tidy
    scheduleRelaunch(slot);
  } else if (c.state === "rejoining") {
    slot.scripted = false; // Rove rejoins it under the same id; run the script again once it's back
  } else if (c.state === "ready" && !slot.scripted) {
    slot.scripted = true;
    slot.restarts = 0;
    void runScript(slot, c.id);
  }
}

async function runScript(slot, id) {
  try {
    const run = await rove.client(id).execute(SCRIPT, { timeout: 60_000 });
    if (run.status === "ok") log(`${slot.name}: script started: ${run.values.map((v) => v.value).join(", ")}`);
    else log(`${slot.name}: script ${run.status}: ${run.error ?? ""}`);
  } catch (e) {
    slot.scripted = false;
    log(`${slot.name}: couldn't run the script: ${e.message}`);
    if (e instanceof SessionEndedError || e instanceof NotLinkedError) onSessionLost(e.message);
  }
}

async function launch(slot) {
  if (paused || stopping) return;
  const before = Math.max(0, ...(await rove.clients.list()).map((c) => c.id));
  try {
    const r = await rove.clients.launch(
      slot.sandbox ? { sandbox: true } : { placeId: Number(args.place), account: slot.userId, options: { autoRejoin: true } },
    );
    // The answer has the clients seen within ~4 s; otherwise find the new one.
    let c = r.clients.find((x) => matches(slot, x));
    for (let i = 0; !c && i < 20; i++) {
      await sleep(1000);
      c = (await rove.clients.list()).find((x) => x.id > before && matches(slot, x) && !slots.some((s) => s.clientId === x.id));
    }
    if (!c) throw new Error("the new client didn't show up");
    slot.clientId = c.id;
    log(`${slot.name}: launched client ${c.id}`);
    onClient(c);
  } catch (e) {
    if (e instanceof SessionEndedError || e instanceof NotLinkedError) return onSessionLost(e.message);
    log(`${slot.name}: launch failed: ${e.message}`);
    scheduleRelaunch(slot, e instanceof RateLimitError ? (e.retryAfter ?? 5) * 1000 : undefined, e instanceof RejectedError);
  }
}

function matches(slot, c) {
  return slot.sandbox ? c.sandbox : c.account?.user_id === slot.userId;
}

function scheduleRelaunch(slot, wait, rejected = false) {
  if (slot.timer || stopping) return;
  // 5 s, 10 s, 20 s ... at most 5 minutes; Rove refusing (limits) waits longer.
  const delay = wait ?? Math.min(300_000, (rejected ? 30_000 : 5000) * 2 ** slot.restarts);
  slot.restarts++;
  log(`${slot.name}: launching again in ${Math.round(delay / 1000)} s`);
  slot.timer = setTimeout(() => {
    slot.timer = undefined;
    void launch(slot);
  }, delay);
}

function onSessionLost(why) {
  if (paused) return;
  paused = true;
  log(`${why}: waiting for a new session (open play.rove.wtf and sign in with Discord)`);
  for (const s of slots) {
    clearTimeout(s.timer);
    s.timer = undefined;
    s.clientId = undefined;
    s.scripted = false;
  }
  void resume();
}

let resuming = false;
async function resume() {
  if (resuming) return;
  resuming = true;
  try {
    while (paused && !stopping) {
      const s = await rove.status().catch(() => undefined);
      if (s?.session.active) {
        paused = false;
        log("session is back: launching again");
        for (const slot of slots) if (!slot.clientId) await launch(slot);
        return;
      }
      await sleep(30_000);
    }
  } finally {
    resuming = false;
  }
}

async function shutdown(stream) {
  if (stopping) return;
  stopping = true;
  log("stopping the bot's clients...");
  for (const s of slots) clearTimeout(s.timer);
  const ids = slots.map((s) => s.clientId).filter((id) => id !== undefined);
  if (ids.length) await rove.clients.stop(ids).catch((e) => log(`stop: ${e.message}`));
  await sleep(ids.length ? 7000 : 0);
  for (const id of ids) await rove.clients.remove(id).catch(() => {});
  await stream?.close();
  log("bye");
}

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const m = /^--([a-z]+)$/.exec(argv[i]);
    if (!m) usage();
    out[m[1]] = argv[i + 1] && !argv[i + 1].startsWith("--") ? argv[++i] : true;
  }
  return out;
}

function usage() {
  console.error("usage: farm-bot.mjs --place <id> --accounts <a,b,...> [--script file.luau] | --sandbox <count>");
  process.exit(2);
}

main().catch((e) => {
  console.error(e.message);
  process.exit(1);
});
