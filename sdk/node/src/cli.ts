#!/usr/bin/env node
// rove-sdk: a small command line for the Rove API, built on this SDK.
import { readFileSync } from "node:fs";
import { Rove } from "./client.js";
import { RoveError } from "./errors.js";
import type { Client, ClientRun, EventKind, LogLine } from "./types.js";
import type { LaunchParams } from "./validate.js";
import { VERSION } from "./version.js";

const HELP = `rove-sdk ${VERSION}: the Rove API from the command line

Usage: rove-sdk [options] <command> [arguments]

Options:
  --key <key>      API key (default: $ROVE_API_KEY, then $ROVE_KEY; prefer those: a key on
                   the command line shows in ps and in your shell history)
  --url <url>      API base URL (default: $ROVE_API_URL, then $ROVE_BASE_URL, then https://api.rove.wtf/api/v1)
  --json           print JSON instead of text
  --timeout <ms>   HTTP timeout per request (default 30000)
  -h, --help       this help; -v, --version: the version

Commands:
  status                                  your key, session and the server's load
  clients [list]                          every client in your session
  clients get <id>
  clients stop <id...|all>
  clients rejoin <id> [--other-server]
  clients remove <id...|ended>
  clients wait <id> [--wait-timeout <ms>]
  launch --sandbox [count]                local Luau sandboxes (no account)
  launch --place <id> --account <name> [--account <name>...]
         [--job <server id>] [--mode any|same|spread] [--stagger <s>]
         [--minutes <n>] [--endless|--no-endless] [--auto-rejoin|--no-auto-rejoin]
         [--physics|--no-physics] [--lightweight] [--lua-memory <MiB>] [--wait]
  exec [file|-] [-e <code>] [--clients all|1,2] [--wait-timeout <ms>] [--no-wait]
                                          run Luau (a file, stdin, or -e) and print each result
  logs [--client <id>] [--after <seq>] [--limit <n>] [--search <text>]
  logs --follow [--client <id>] [--tail <n>]
  events [--kinds client,output,job,batch] [--clients 1,2]
                                          the event stream as JSON lines (Ctrl-C stops)
  accounts                                your Roblox accounts (names only)
  webhooks [list]
  webhooks create <url> [--events client,job] [--clients 1,2] [--secret <s>]
  webhooks remove <id>
  webhooks test <id>

Exit codes: 0 ok, 1 an API or network error, 2 a usage error, 3 a run that failed on a client.
`;

class UsageError extends Error {}

interface Parsed {
  positional: string[];
  flags: Map<string, string[]>;
}

const VALUE_FLAGS = new Set([
  "key", "url", "timeout", "place", "account", "job", "mode", "stagger", "minutes", "lua-memory", "clients", "client",
  "after", "limit", "search", "tail", "kinds", "events", "secret", "e", "wait-timeout", "sandbox",
]);

function parse(argv: string[]): Parsed {
  const positional: string[] = [];
  const flags = new Map<string, string[]>();
  const add = (k: string, v: string) => flags.set(k, [...(flags.get(k) ?? []), v]);
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]!;
    if (a === "--") {
      positional.push(...argv.slice(i + 1));
      break;
    }
    if (a === "-h") add("help", "true");
    else if (a === "-v") add("version", "true");
    else if (a === "-e") {
      if (i + 1 >= argv.length) throw new UsageError("-e needs Luau code");
      add("e", argv[++i]!);
    } else if (a.startsWith("--")) {
      const eq = a.indexOf("=");
      const name = eq > 0 ? a.slice(2, eq) : a.slice(2);
      if (eq > 0) add(name, a.slice(eq + 1));
      else if (name === "sandbox") {
        const next = argv[i + 1];
        add(name, next !== undefined && /^\d+$/.test(next) ? argv[++i]! : "true");
      } else if (VALUE_FLAGS.has(name)) {
        if (i + 1 >= argv.length) throw new UsageError(`--${name} needs a value`);
        add(name, argv[++i]!);
      } else add(name, "true");
    } else positional.push(a);
  }
  return { positional, flags };
}

const one = (p: Parsed, k: string) => p.flags.get(k)?.at(-1);
const has = (p: Parsed, k: string) => p.flags.has(k);

function int(v: string | undefined, name: string): number | undefined {
  if (v === undefined) return undefined;
  if (!/^\d+$/.test(v)) throw new UsageError(`${name} is a whole number`);
  return Number(v);
}

function ids(list: string[], name = "id"): number[] {
  if (list.length === 0) throw new UsageError(`Give a client ${name}`);
  return list.flatMap((s) => s.split(",")).filter(Boolean).map((s) => int(s, `client ${name}`)!);
}

function selector(v: string | undefined): "all" | number[] {
  if (v === undefined || v === "all") return "all";
  return ids([v]);
}

function boolFlag(p: Parsed, name: string): boolean | undefined {
  if (has(p, name)) return true;
  if (has(p, `no-${name}`)) return false;
  return undefined;
}

const out = (s: string) => process.stdout.write(s + "\n");
const json = (v: unknown) => out(JSON.stringify(v, null, 2));

function clientLine(c: Client): string {
  const who = c.sandbox ? "sandbox" : c.account?.user_name ?? c.label ?? "?";
  const game = c.sandbox ? "" : c.game.place_id ? ` place ${c.game.place_id}` : "";
  const end = c.end_reason ? ` (${c.end_reason})` : "";
  return `${String(c.id).padStart(4)}  ${c.state.padEnd(9)} ${c.status.padEnd(11)} ${who}${game}${end}`;
}

function printRun(r: ClientRun): void {
  const head = `client ${r.client}: ${r.status}`;
  if (r.status === "ok") out(r.values.length ? `${head}  ${r.values.map((v) => `${v.value} (${v.type})`).join(", ")}` : head);
  else out(r.error ? `${head}  ${r.error}` : head);
  for (const l of r.output) out(`  [${l.level}] ${l.text}${l.repeat && l.repeat > 1 ? ` (x${l.repeat})` : ""}`);
  if (r.output_truncated) out("  … output truncated");
}

function logLine(l: LogLine): string {
  const t = new Date(l.ts).toISOString().slice(11, 23);
  return `${t} #${l.client} ${l.level.padEnd(6)} ${l.text}${l.repeat && l.repeat > 1 ? ` (x${l.repeat})` : ""}`;
}

async function readStdin(): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const c of process.stdin) chunks.push(c as Buffer);
  return Buffer.concat(chunks).toString("utf8");
}

async function main(argv: string[]): Promise<number> {
  const p = parse(argv);
  if (has(p, "version")) {
    out(VERSION);
    return 0;
  }
  const [cmd, sub, ...rest] = p.positional;
  if (has(p, "help") || !cmd || cmd === "help") {
    out(HELP);
    return cmd || has(p, "help") ? 0 : 2;
  }
  const asJson = has(p, "json");
  const timeout = int(one(p, "timeout"), "--timeout");
  const key = one(p, "key");
  const url = one(p, "url");
  const rove = new Rove({
    ...(key ? { apiKey: key } : {}),
    ...(url ? { baseUrl: url } : {}),
    ...(timeout !== undefined ? { timeout } : {}),
    userAgent: "rove-sdk-cli",
  });

  switch (cmd) {
    case "status": {
      const s = await rove.status();
      if (asJson) return json(s), 0;
      out(`key      ${s.key.name} (${s.key.hint}) scopes ${s.key.scopes.join(", ")}`);
      out(`user     ${s.user.name} (Discord ${s.user.discord_id})`);
      out(
        s.session.active
          ? `session  active: ${s.session.running} running of ${s.session.max_clients}, ${s.session.clients} in the list, ends after ${s.session.idle_minutes} idle minutes`
          : `session  ${s.session.linked ? "linked, not active" : "not linked: open play.rove.wtf and sign in with Discord"}`,
      );
      out(`server   ${s.server.clients} of ${s.server.max_clients} clients`);
      return 0;
    }
    case "clients": {
      const action = sub ?? "list";
      if (action === "list") {
        const list = await rove.clients.list();
        if (asJson) return json(list), 0;
        if (list.length === 0) out("No clients.");
        for (const c of list) out(clientLine(c));
        return 0;
      }
      if (action === "get") {
        const c = await rove.clients.get(ids(rest)[0]!);
        if (asJson) return json(c), 0;
        out(clientLine(c));
        return 0;
      }
      if (action === "stop") {
        const stopping = rest[0] === "all" ? await rove.clients.stopAll() : await rove.clients.stop(ids(rest));
        if (asJson) return json({ stopping }), 0;
        out(stopping.length ? `Stopping ${stopping.join(", ")}` : "None was running.");
        return 0;
      }
      if (action === "rejoin") {
        const r = await rove.clients.rejoin(ids(rest)[0]!, { sameServer: !has(p, "other-server") });
        if (asJson) return json(r), 0;
        out(`Rejoining: client ${r.replaces} -> ${r.clients.map((c) => c.id).join(", ") || "(starting)"}${r.same_server ? " on the same server" : ""}`);
        return 0;
      }
      if (action === "remove") {
        const gone = rest[0] === "ended" ? await rove.clients.removeEnded() : await Promise.all(ids(rest).map(async (id) => (await rove.clients.remove(id), id)));
        if (asJson) return json({ removed: gone }), 0;
        out(gone.length ? `Removed ${gone.join(", ")}` : "Nothing to remove.");
        return 0;
      }
      if (action === "wait") {
        const waitTimeout = int(one(p, "wait-timeout"), "--wait-timeout");
        const c = await rove.clients.waitUntilReady(ids(rest)[0]!, waitTimeout !== undefined ? { timeout: waitTimeout } : {});
        if (asJson) return json(c), 0;
        out(clientLine(c));
        return 0;
      }
      throw new UsageError(`Unknown: clients ${action}`);
    }
    case "launch": {
      const opts = {
        minutes: int(one(p, "minutes"), "--minutes"),
        endless: boolFlag(p, "endless"),
        autoRejoin: boolFlag(p, "auto-rejoin"),
        physics: boolFlag(p, "physics"),
        lightweight: boolFlag(p, "lightweight"),
        luaMemoryMib: int(one(p, "lua-memory"), "--lua-memory"),
      };
      const options = Object.fromEntries(Object.entries(opts).filter(([, v]) => v !== undefined));
      let params: LaunchParams;
      if (has(p, "sandbox")) {
        const n = one(p, "sandbox");
        if (sub !== undefined || rest.length) throw new UsageError("launch --sandbox takes a count, like --sandbox 2");
        params = { sandbox: n === "true" ? true : int(n, "--sandbox")! };
      } else {
        const place = int(one(p, "place") ?? sub, "--place");
        const accounts = p.flags.get("account") ?? [];
        if (place === undefined) throw new UsageError("Say which game: --place <id> (or --sandbox)");
        if (accounts.length === 0) throw new UsageError("Say which account: --account <label or user id>");
        params = { placeId: place, ...(accounts.length === 1 ? { account: accounts[0]! } : { accounts }) };
        const job = one(p, "job");
        const mode = one(p, "mode");
        const stagger = int(one(p, "stagger"), "--stagger");
        if (job) params.jobId = job;
        if (mode) params.serverMode = mode as "any" | "same" | "spread";
        if (stagger !== undefined) params.staggerSeconds = stagger;
      }
      if (Object.keys(options).length) params.options = options;
      if (has(p, "wait")) {
        const waitTimeout = int(one(p, "wait-timeout"), "--wait-timeout");
        const handles = await rove.clients.launchAndWait(params, waitTimeout !== undefined ? { timeout: waitTimeout } : {});
        const list = await Promise.all(handles.map((h) => h.get()));
        if (asJson) return json(list), 0;
        for (const c of list) out(clientLine(c));
        return 0;
      }
      const r = await rove.clients.launch(params);
      if (asJson) return json(r), 0;
      out(`Launching ${r.expected} (batch ${r.batch}): ${r.clients.map((c) => c.id).join(", ") || "clients appear shortly"}`);
      return 0;
    }
    case "exec": {
      let source = one(p, "e");
      const file = sub;
      if (source === undefined) {
        if (!file || file === "-") source = await readStdin();
        else source = readFileSync(file, "utf8");
      }
      const waitTimeout = int(one(p, "wait-timeout"), "--wait-timeout");
      const job = await rove.execute(source, {
        clients: selector(one(p, "clients")),
        wait: !has(p, "no-wait"),
        ...(waitTimeout !== undefined ? { timeout: waitTimeout } : {}),
      });
      if (asJson) json(job);
      else {
        if (job.state !== "done") out(`${job.job} still running (rove-sdk can't wait more; GET /jobs/${job.job})`);
        for (const r of job.clients) printRun(r);
      }
      return job.clients.every((c) => c.status === "ok" || c.status === "running" || c.status === "queued") ? 0 : 3;
    }
    case "logs": {
      const client = int(one(p, "client"), "--client");
      if (has(p, "follow")) {
        const ac = new AbortController();
        process.once("SIGINT", () => ac.abort());
        process.once("SIGTERM", () => ac.abort());
        const after = int(one(p, "after"), "--after");
        const tail = int(one(p, "tail"), "--tail") ?? 20;
        for await (const l of rove.logs.follow({ ...(client !== undefined ? { client } : {}), ...(after !== undefined ? { after } : {}), tail, signal: ac.signal })) {
          out(asJson ? JSON.stringify(l) : logLine(l));
        }
        return 0;
      }
      const search = one(p, "search");
      if (search !== undefined) {
        const page = await rove.logs.search(search, client !== undefined ? { client } : {});
        if (asJson) return json(page), 0;
        for (const l of page.lines) out(logLine(l));
        return 0;
      }
      const after = int(one(p, "after"), "--after");
      const limit = int(one(p, "limit"), "--limit");
      const page = await rove.logs.list({ ...(client !== undefined ? { client } : {}), ...(after !== undefined ? { after } : {}), ...(limit !== undefined ? { limit } : {}) });
      if (asJson) return json(page), 0;
      for (const l of page.lines) out(logLine(l));
      if (page.more) out(`… more: rove-sdk logs --after ${page.next}`);
      return 0;
    }
    case "events": {
      const kinds = one(p, "kinds")?.split(",").filter(Boolean) as EventKind[] | undefined;
      const clients = one(p, "clients") ? ids([one(p, "clients")!]) : undefined;
      const stream = rove.events.connect({ ...(kinds ? { kinds } : {}), ...(clients ? { clients } : {}) });
      process.once("SIGINT", () => void stream.close());
      process.once("SIGTERM", () => void stream.close());
      stream.on("reconnecting", (i) => process.stderr.write(`reconnecting in ${Math.round(i.delay)} ms${i.error ? ` (${i.error.message})` : ""}\n`));
      for await (const e of stream) out(JSON.stringify(e));
      return 0;
    }
    case "accounts": {
      const list = await rove.accounts.list();
      if (asJson) return json(list), 0;
      if (list.length === 0) out("No accounts. Add them on play.rove.wtf.");
      for (const a of list) out(`${String(a.user_id).padStart(12)}  ${a.label.padEnd(20)} ${a.user_name}${a.status !== "valid" ? `  (${a.status})` : ""}`);
      return 0;
    }
    case "webhooks": {
      const action = sub ?? "list";
      if (action === "list") {
        const l = await rove.webhooks.list();
        if (asJson) return json(l), 0;
        if (l.webhooks.length === 0) out("No webhooks.");
        for (const h of l.webhooks) {
          const last = h.last_delivery ? ` last ${h.last_delivery.ok ? "ok" : "failed"}${h.last_delivery.status ? ` ${h.last_delivery.status}` : ""}` : "";
          out(`${h.id}  ${h.events.join(",").padEnd(10)} ${h.url}${h.disabled ? "  (paused)" : ""}${h.failures ? `  ${h.failures} failures` : ""}${last}`);
        }
        return 0;
      }
      if (action === "create") {
        const target = rest[0];
        if (!target) throw new UsageError("webhooks create <url>");
        const events = one(p, "events")?.split(",").filter(Boolean) as Array<"client" | "job"> | undefined;
        const clients = one(p, "clients") ? ids([one(p, "clients")!]) : undefined;
        const secret = one(p, "secret");
        const h = await rove.webhooks.create({ url: target, ...(events ? { events } : {}), ...(clients ? { clients } : {}), ...(secret ? { secret } : {}) });
        if (asJson) return json(h), 0;
        out(`Created ${h.id} for ${h.url}`);
        if (h.secret) out(`secret (shown once): ${h.secret}`);
        return 0;
      }
      if (action === "remove") {
        if (!rest[0]) throw new UsageError("webhooks remove <id>");
        await rove.webhooks.remove(rest[0]);
        if (!asJson) out(`Removed ${rest[0]}`);
        else json({ removed: rest[0] });
        return 0;
      }
      if (action === "test") {
        if (!rest[0]) throw new UsageError("webhooks test <id>");
        const r = await rove.webhooks.test(rest[0]);
        if (asJson) return json(r), 0;
        out(r.delivered ? `Delivered (HTTP ${r.status})` : `Not delivered: ${r.error ?? `HTTP ${r.status}`}`);
        return r.delivered ? 0 : 1;
      }
      throw new UsageError(`Unknown: webhooks ${action}`);
    }
    default:
      throw new UsageError(`Unknown command ${cmd} (rove-sdk --help lists them)`);
  }
}

main(process.argv.slice(2)).then(
  (code) => {
    process.exitCode = code;
  },
  (e: unknown) => {
    if (e instanceof UsageError) {
      process.stderr.write(`rove-sdk: ${e.message}\n`);
      process.exitCode = 2;
    } else if (e instanceof RoveError) {
      process.stderr.write(`rove-sdk: ${e.message}${e.code ? ` [${e.code}${e.status ? ` ${e.status}` : ""}]` : ""}\n`);
      process.exitCode = 1;
    } else {
      process.stderr.write(`rove-sdk: ${e instanceof Error ? e.stack ?? e.message : String(e)}\n`);
      process.exitCode = 1;
    }
  },
);
