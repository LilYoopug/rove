// A chat-command handler for a Discord bot (or any chat bot): `!launch`,
// `!run`, `!stop`, `!clients`, `!logs`, `!walk`, `!jump`, `!click`. It has no
// dependencies; plug `handleCommand` into your bot library, for example
// discord.js:
//
//   import { Client, GatewayIntentBits } from "discord.js";
//   import { handleCommand } from "./discord-bot.mjs";
//   const bot = new Client({ intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildMessages, GatewayIntentBits.MessageContent] });
//   bot.on("messageCreate", (m) => {
//     if (!m.author.bot) void handleCommand(m.content, { userId: m.author.id, reply: (text) => m.reply(text) });
//   });
//   bot.login(process.env.DISCORD_TOKEN);
//
// Run it on its own to try the commands in a terminal:
//
//   ROVE_API_KEY=rove_... ALLOWED_USERS=me node examples/discord-bot.mjs
//
// Only the user ids in ALLOWED_USERS (comma-separated) may use it: the key
// controls your Rove.
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import {
  ExecutionError,
  ForbiddenError,
  NotFoundError,
  NotLinkedError,
  PayloadTooLargeError,
  RateLimitError,
  RejectedError,
  Rove,
  SessionEndedError,
  ValidationError,
} from "rove-sdk";

const rove = new Rove({ userAgent: "discord-bot-example/1.0" });
const allowed = new Set((process.env.ALLOWED_USERS ?? "").split(",").map((s) => s.trim()).filter(Boolean));
const PREFIX = "!";
const MAX = 1900; // Discord's message limit is 2000

const HELP = [
  "`!status` your Rove session",
  "`!clients` your clients",
  "`!launch <place id> <account> [account...]` join a game (`!sandbox [n]` for Luau sandboxes)",
  "`!run <id|all> <luau>` run Luau (a ```lua code block``` works too)",
  "`!logs <id> [lines]` the latest console lines",
  "`!stop <id|all>` leave",
  "`!walk <id> <forward|back|left|right> [seconds]`, `!jump <id>`, `!goto <id> <x> <y> <z>`, `!click <id> <gui path>`",
].join("\n");

const fmt = (c) => `\`${c.id}\` ${c.state} · ${c.status}${c.sandbox ? " · sandbox" : ` · ${c.account?.user_name ?? c.label} · place ${c.game.place_id ?? "?"}`}`;
const clip = (s) => (s.length > MAX ? s.slice(0, MAX - 1) + "…" : s);
const id = (s) => {
  if (!/^\d+$/.test(s ?? "")) throw new ValidationError("Give a client id, like 3");
  return Number(s);
};

const commands = {
  async status() {
    const s = await rove.status();
    if (!s.session.active) return "Your Rove session isn't active: open play.rove.wtf and sign in with Discord.";
    return `**${s.user.name}**: ${s.session.running}/${s.session.max_clients} clients running, ${s.session.clients} in the list.`;
  },
  async clients() {
    const list = await rove.clients.list();
    return list.length ? list.map(fmt).join("\n") : "No clients.";
  },
  async launch([place, ...accounts]) {
    if (!/^\d+$/.test(place ?? "") || accounts.length === 0) return "Usage: `!launch <place id> <account> [account...]`";
    const r = await rove.clients.launch({ placeId: Number(place), accounts });
    return `Launching ${r.expected} client${r.expected === 1 ? "" : "s"}${r.clients.length ? ` (${r.clients.map((c) => `\`${c.id}\``).join(", ")})` : ""}. Joining takes 10-60 s.`;
  },
  async sandbox([n = "1"]) {
    const r = await rove.clients.launch({ sandbox: Number(n) });
    return `Starting ${r.expected} sandbox${r.expected === 1 ? "" : "es"}.`;
  },
  async run([target, ...rest], raw) {
    const code = /```(?:lua|luau)?\n?([\s\S]*?)```/.exec(raw)?.[1] ?? rest.join(" ");
    if (!target || !code.trim()) return "Usage: `!run <id|all> <luau>`";
    const job = await rove.execute(code, { clients: target === "all" ? "all" : [id(target)], timeout: 30_000 });
    return clip(
      job.clients
        .map((r) => {
          const head = r.status === "ok" ? `\`${r.client}\` ✓ ${r.values.map((v) => v.value).join(", ") || "(nothing returned)"}` : `\`${r.client}\` ✗ ${r.status}${r.error ? `: ${r.error}` : ""}`;
          const out = r.output.slice(-10).map((l) => `  ${l.text}`).join("\n");
          return out ? `${head}\n\`\`\`\n${out}\n\`\`\`` : head;
        })
        .join("\n"),
    );
  },
  async logs([target, n = "15"]) {
    const client = id(target);
    let after = 0;
    let lines = [];
    for (;;) {
      const page = await rove.logs.list({ client, after, limit: 1000 });
      lines = lines.concat(page.lines).slice(-Number(n));
      if (!page.more) break;
      after = page.next;
    }
    return lines.length ? clip("```\n" + lines.map((l) => `[${l.level}] ${l.text}`).join("\n") + "\n```") : "Nothing printed yet.";
  },
  async stop([target]) {
    const stopping = target === "all" ? await rove.clients.stopAll() : await rove.clients.stop(id(target));
    return stopping.length ? `Stopping ${stopping.map((x) => `\`${x}\``).join(", ")}.` : "None was running.";
  },
  async walk([target, direction = "forward", seconds = "2"]) {
    const m = await rove.client(id(target)).move(direction, Math.min(10, Number(seconds)) * 1000);
    if (m.pulled_back) return "The server moved the character back (this server doesn't take Rove's walking yet); try `!jump` or another server.";
    return `Walked ${m.distance.toFixed(1)} studs.`;
  },
  async jump([target]) {
    const j = await rove.client(id(target)).jump();
    return j.jumped ? `Jumped ${j.rise.toFixed(1)} studs (${j.states.join(" → ")}).` : "The jump didn't take.";
  },
  async goto([target, x, y, z]) {
    const w = await rove.client(id(target)).walkTo([Number(x), Number(y), Number(z)], { timeout: 20_000 });
    return w.arrived ? `Arrived in ${w.seconds.toFixed(1)} s.` : `Stopped ${w.distance.toFixed(1)} studs short${w.pulled_back ? " (the server moved it back)" : ""}.`;
  },
  async click([target, ...path]) {
    const r = await rove.client(id(target)).clickGui(path.join(" "));
    return `Clicked ${r.gui} (${r.fired.filter((f) => f.handlers > 0).map((f) => f.signal).join(", ") || "no handlers"}).`;
  },
  async help() {
    return HELP;
  },
};

/** Handles one chat message; replies through `reply`. Messages without the prefix are ignored. */
export async function handleCommand(text, { userId, reply }) {
  if (!text.startsWith(PREFIX)) return;
  const [name, ...words] = text.slice(PREFIX.length).trim().split(/\s+/);
  const command = commands[name?.toLowerCase()];
  if (!command) return;
  if (!allowed.has(String(userId))) return reply("You can't use this bot.");
  try {
    await reply(await command(words, text));
  } catch (e) {
    await reply(explain(e));
  }
}

/** A short, friendly text for each kind of error. */
function explain(e) {
  if (e instanceof SessionEndedError || e instanceof NotLinkedError) return "The Rove session isn't there: open play.rove.wtf and sign in with Discord, then try again.";
  if (e instanceof RateLimitError) return `Too fast: try again in ${e.retryAfter ?? 5} s.`;
  if (e instanceof ForbiddenError) return `The bot's API key lacks the "${e.scope ?? "?"}" scope.`;
  if (e instanceof NotFoundError) return e.message;
  if (e instanceof RejectedError) return `Rove said no: ${e.message}`;
  if (e instanceof ValidationError || e instanceof PayloadTooLargeError) return e.message;
  if (e instanceof ExecutionError) return `It failed: ${e.failures.map((f) => f.error ?? f.status).join("; ")}`;
  if (e instanceof TypeError) return e.message;
  console.error(e);
  return `Something went wrong: ${e.message}`;
}

// Run directly: read commands from the terminal as user "me", one at a time
// (a ``` code block may span lines, as in a chat message).
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (allowed.size === 0) allowed.add("me");
  const rl = createInterface({ input: process.stdin, output: process.stdout, prompt: "> " });
  let pending = "";
  let queue = Promise.resolve();
  rl.prompt();
  rl.on("line", (line) => {
    pending = pending ? `${pending}\n${line}` : line;
    if ((pending.match(/```/g) ?? []).length % 2 === 1) return; // inside a code block
    const message = pending.trim();
    pending = "";
    queue = queue.then(() => handleCommand(message, { userId: "me", reply: async (t) => console.log(t) })).then(() => rl.prompt());
  });
  rl.on("close", () => void queue.then(() => process.exit(0)));
}
