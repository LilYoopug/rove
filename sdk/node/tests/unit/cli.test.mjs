// The rove-sdk command line against the mock server: each command, --json,
// exit codes, the key and URL from the environment or flags.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, beforeEach, describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { KEY, client, startMock } from "../helpers/mock.mjs";

const CLI = fileURLToPath(new URL("../../dist/esm/cli.js", import.meta.url));
let mock;
let dir;
before(async () => {
  mock = await startMock();
  dir = mkdtempSync(join(tmpdir(), "rove-sdk-cli-"));
});
after(async () => {
  await mock.close();
  rmSync(dir, { recursive: true, force: true });
});
beforeEach(() => mock.reset());

/** Runs the CLI (asynchronously: the mock server lives in this process). */
function run(args, { input, env = {}, kill } = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [CLI, ...args], {
      env: { PATH: process.env.PATH, ROVE_API_KEY: KEY, ROVE_API_URL: mock.url, ...env },
      stdio: ["pipe", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("close", (code) => resolve({ code, stdout, stderr }));
    if (input !== undefined) child.stdin.end(input);
    else child.stdin.end();
    if (kill) setTimeout(() => child.kill("SIGINT"), kill);
  });
}

describe("cli", () => {
  test("--version, --help, and no command", async () => {
    assert.equal((await run(["--version"])).stdout.trim(), "1.0.0");
    const help = await run(["--help"]);
    assert.equal(help.code, 0);
    for (const c of ["status", "clients", "launch", "exec", "logs", "events", "accounts", "webhooks"]) assert.match(help.stdout, new RegExp(`\\n  ${c}`));
    assert.equal((await run([])).code, 2);
    const bad = await run(["frobnicate"]);
    assert.equal(bad.code, 2);
    assert.match(bad.stderr, /Unknown command frobnicate/);
  });

  test("status, text and --json; the User-Agent names the CLI", async () => {
    const r = await run(["status"]);
    assert.equal(r.code, 0, r.stderr);
    assert.match(r.stdout, /session {2}active: 0 running of 3/);
    const j = JSON.parse((await run(["status", "--json"])).stdout);
    assert.equal(j.session.max_clients, 3);
    assert.match(mock.last("GET", "/api/v1/status").headers["user-agent"], /^rove-sdk-node\/1\.0\.0 \(.*\) rove-sdk-cli$/);
  });

  test("--key and --url flags win over the environment; a missing key is a clear error", async () => {
    const r = await run(["status", "--key", KEY, "--url", mock.url], { env: { ROVE_API_KEY: "", ROVE_API_URL: "http://127.0.0.1:9/api/v1" } });
    assert.equal(r.code, 0, r.stderr);
    const none = await run(["status"], { env: { ROVE_API_KEY: "" } });
    assert.equal(none.code, 1);
    assert.match(none.stderr, /No API key/);
  });

  test("launch (sandbox and game flags), clients, get, stop, remove", async () => {
    let r = await run(["launch", "--sandbox", "2"]);
    assert.equal(r.code, 0, r.stderr);
    assert.match(r.stdout, /Launching 2 \(batch abcdef0123\)/);
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, { sandbox: 2 });
    r = await run(["launch", "--place", "1818", "--account", "Main", "--account", "123", "--mode", "same", "--stagger", "10", "--no-auto-rejoin", "--minutes", "5", "--no-endless", "--lua-memory", "128"]);
    assert.equal(r.code, 0, r.stderr);
    assert.deepEqual(mock.last("POST", "/api/v1/clients").body, {
      place_id: 1818,
      accounts: ["Main", "123"],
      server_mode: "same",
      stagger_seconds: 10,
      options: { minutes: 5, endless: false, auto_rejoin: false, lua_memory_mib: 128 },
    });
    const list = await run(["clients"]);
    assert.equal(list.stdout.trim().split("\n").length, 4);
    assert.match(list.stdout, /^ {3}1 {2}ready/m);
    assert.equal(JSON.parse((await run(["clients", "get", "1", "--json"])).stdout).id, 1);
    assert.match((await run(["clients", "stop", "1", "2"])).stdout, /Stopping 1, 2/);
    assert.match((await run(["clients", "remove", "ended"])).stdout, /Removed 1, 2/);
    const missing = await run(["clients", "get", "99"]);
    assert.equal(missing.code, 1);
    assert.match(missing.stderr, /You have no client 99 \[client_not_found 404\]/);
    assert.match((await run(["clients", "stop", "all"])).stdout, /Stopping 3, 4/);
    assert.match((await run(["clients", "stop", "all"])).stdout, /None was running/);
    assert.equal((await run(["launch", "--place", "1818"])).code, 2, "an account is needed");
    assert.equal((await run(["launch", "--sandbox", "x"])).code, 2);
  });

  test("exec: -e, a file, stdin; a failed run exits 3", async () => {
    mock.state.clients.set(1, client(1));
    mock.state.nextId = 2;
    let r = await run(["exec", "-e", "return 6 * 7", "--clients", "1"]);
    assert.equal(r.code, 0, r.stderr);
    assert.match(r.stdout, /client 1: ok/);
    assert.deepEqual(mock.last("POST", "/api/v1/execute").body.clients, [1]);
    const file = join(dir, "s.luau");
    writeFileSync(file, 'print("from a file")');
    await run(["exec", file]);
    assert.equal(mock.last("POST", "/api/v1/execute").body.source, 'print("from a file")');
    assert.equal(mock.last("POST", "/api/v1/execute").body.clients, "all");
    await run(["exec", "-"], { input: "return 'stdin'" });
    assert.equal(mock.last("POST", "/api/v1/execute").body.source, "return 'stdin'");
    mock.route("POST", "/api/v1/execute", () => ({
      status: 200,
      body: { job: "job_0000000000000009", state: "done", created: 1, finished: 2, clients: [{ client: 1, status: "error", values: [], error: "script:1: boom", output: [], output_truncated: false }] },
    }));
    r = await run(["exec", "-e", "error('boom')"]);
    assert.equal(r.code, 3);
    assert.match(r.stdout, /client 1: error {2}script:1: boom/);
    r = await run(["exec", "-e", "x", "--no-wait", "--json"]);
    assert.equal(mock.last("POST", "/api/v1/execute").body.wait, false);
    assert.equal(JSON.parse(r.stdout).job, "job_0000000000000009");
  });

  test("logs: a page, search, and --follow until Ctrl-C", async () => {
    for (let i = 1; i <= 5; i++) mock.state.logs.push({ seq: i * 10, client: 1, ts: 1766703600000 + i, level: "print", text: `line ${i}` });
    let r = await run(["logs", "--limit", "2"]);
    assert.equal(r.code, 0, r.stderr);
    assert.match(r.stdout, /#1 print {2}line 1\n.*line 2\n… more: rove-sdk logs --after 20/);
    r = await run(["logs", "--search", "line 4", "--json"]);
    assert.equal(JSON.parse(r.stdout).lines[0].text, "line 4");
    r = await run(["logs", "--follow", "--tail", "2", "--json"], { kill: 1500 });
    assert.equal(r.code, 0, r.stderr);
    assert.deepEqual(r.stdout.trim().split("\n").map((l) => JSON.parse(l).text), ["line 4", "line 5"]);
  });

  test("events: JSON lines until Ctrl-C", async () => {
    mock.state.clients.set(1, client(1));
    const r = await run(["events", "--kinds", "client,job"], { kill: 1500 });
    assert.equal(r.code, 0, r.stderr);
    const types = r.stdout.trim().split("\n").map((l) => JSON.parse(l).type);
    assert.deepEqual(types.slice(0, 3), ["hello", "session", "clients"]);
  });

  test("accounts and webhooks", async () => {
    mock.state.accounts.push({ id: "b".repeat(32), label: "Main", user_id: 123, user_name: "main_user", display_name: "Main", alias: "", group: "", favorite: false, status: "valid" });
    assert.match((await run(["accounts"])).stdout, /123 {2}Main +main_user/);
    let r = await run(["webhooks", "create", "https://example.com/rove", "--events", "job", "--clients", "1,2"]);
    assert.equal(r.code, 0, r.stderr);
    assert.match(r.stdout, /Created wh_00000000001 for https:\/\/example\.com\/rove\nsecret \(shown once\): whsec_0+/);
    assert.deepEqual(mock.last("POST", "/api/v1/webhooks").body, { url: "https://example.com/rove", events: ["job"], clients: [1, 2] });
    assert.match((await run(["webhooks"])).stdout, /wh_00000000001 {2}job/);
    assert.match((await run(["webhooks", "test", "wh_00000000001"])).stdout, /Delivered \(HTTP 200\)/);
    assert.match((await run(["webhooks", "remove", "wh_00000000001"])).stdout, /Removed wh_00000000001/);
    r = await run(["webhooks", "create", "not a url"]);
    assert.equal(r.code, 1);
    assert.match(r.stderr, /That isn't a web address/);
  });
});
