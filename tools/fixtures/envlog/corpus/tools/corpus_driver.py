#!/usr/bin/env python3
"""Env logger corpus runner (C3, ~/relcheck/envlog/DESIGN.md §12.4).

Runs every corpus script in a fresh offline sandbox worker (`rove-terminal --worker
--offline`), with env logging (`{"op":"execute","source":…,"envlog":{…}}`, §3.8),
pulls the outputs through the `envlog.*` live group (§9.2) and checks them against
expected.json.

Modes:
  envlog   (default) run with env logging and check expectations
  plain    run without env logging; checks only that the script runs in today's
           sandbox (no syntax error, no unexpected uncaught error); works on any
           worker build, so it validates the corpus itself
  both     envlog, plus a plain run for the scripts with compare_plain (I1 probes)
  validate no worker: check expected.json against the scripts and the schema enums

Safety: every worker gets a dead SOCKS proxy (127.0.0.1:9) through --proxy-file, so
no corpus script can reach the network in any mode, even on a worker whose sandbox
does not fake HTTP yet. Endpoints in the corpus are fake anyway.

Stdlib only. zstd+b64 JSON chunks are decoded with the `zstd` CLI.
"""
import argparse
import base64
import fnmatch
import json
import os
import queue
import re
import subprocess
import tempfile
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.dirname(HERE)

FLAGS = set("""cookie secret webhook exfil http ip_grab remote_code obfuscated purchase persistence
teleport kick file_write file_read file_delete clipboard hook tamper metatable disables_game_code
remote_spam remote input interaction identity fingerprint env chat social account voice
character_mod hidden_property physics_exploit scans_memory http_attempt websocket gui_inject setting
error""".split())
CATEGORIES = set("globals executor game_api remotes http files tasks code errors hooks other".split())
KINDS = set("""global_read import_read global_write env_read env_write iterate index new_index call spawn
connect resume yield load error thread_end hook_run repeat""".split())
END_REASONS = set("stopped time_limit idle finished memory client_ended error".split())
ENTRY_KEYS = set("""kind group notes flags flags_absent flags_exact categories categories_absent callees
callees_absent event_kinds lua_contains lua_not_contains json_contains json_not_contains
leak_with_seam min_events max_events end_reasons cut compare_plain probes slow fake_http
max_seconds idle_seconds detail plain_errors_ok plain_expect_error skip_plain lua_compiles
spawns_min threads_min chunks_min json_max_bytes lua_max_bytes callees_not_errored
lua_regex lua_not_regex output_contains output_not_contains replay_output""".split())

TEST_COOKIE = ("_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-"
               "to-steal-your-ROBUX-and-items.|_ROVECORPUSFAKECOOKIE0123456789ABCDEF0123456789ABCDEF"
               "0123456789ABCDEF")


# ---------------------------------------------------------------- worker session

class Worker:
    def __init__(self, binary, seconds, data_root, proxy, fake_cookie, log_path):
        env = dict(os.environ)
        env["ROVE_PROXY_ALLOW_PRIVATE"] = "1"
        if data_root:
            env["ROVE_DATA_ROOT"] = data_root
        env.pop("ROVE_WORKSPACE_DIR", None)  # §6.2: sandbox files stay in the VM
        if fake_cookie:
            env["ROVE_ENVLOG_TEST_COOKIE"] = TEST_COOKIE
        args = [binary, "--worker", "--offline", "--seconds", str(seconds), "--proxy-file", proxy]
        self.log = open(log_path, "w")
        self.p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, env=env, bufsize=0)
        self.q = queue.Queue()
        self.outputs = []          # runtime output text, in order
        self.runtime = []          # runtime replies
        self.lock = threading.Lock()
        self.next_id = 1
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._drain_err, daemon=True).start()

    def _drain_err(self):
        for _ in iter(self.p.stderr.readline, b""):
            pass

    def _read(self):
        for raw in iter(self.p.stdout.readline, b""):
            try:
                msg = json.loads(raw)
            except ValueError:
                continue
            if msg.get("kind") == "telemetry":
                continue
            if msg.get("kind") == "runtime":
                rep = msg.get("reply") or {}
                with self.lock:
                    self.runtime.append(rep)
                    if rep.get("output"):
                        self.outputs.append(rep["output"])
            line = json.dumps(msg)
            try:
                self.log.write((line if len(line) < 4000 else line[:4000] + "…") + "\n")
            except ValueError:
                pass  # closed after the run
            self.q.put(msg)
        self.q.put(None)

    def send(self, obj):
        data = (json.dumps(obj) + "\n").encode()
        if len(data) > 2 * 1024 * 1024:
            raise RuntimeError("frame over the worker's 2 MiB limit")
        self.p.stdin.write(data)
        self.p.stdin.flush()

    def wait_for(self, pred, timeout):
        """Next message satisfying pred; other messages are dropped (they are logged)."""
        end = time.time() + timeout
        while True:
            left = end - time.time()
            if left <= 0:
                return None
            try:
                msg = self.q.get(timeout=left)
            except queue.Empty:
                return None
            if msg is None:
                raise RuntimeError("worker exited")
            if pred(msg):
                return msg

    def live(self, action, args, timeout=30):
        rid = "c%d" % self.next_id
        self.next_id += 1
        self.send({"op": "live", "id": rid, "action": action, "args": args})
        msg = self.wait_for(lambda m: m.get("kind") == "live_reply" and m.get("id") == rid, timeout)
        if msg is None:
            raise RuntimeError("%s: no reply in %ss" % (action, timeout))
        if not msg.get("ok"):
            raise RuntimeError("%s: %s" % (action, msg.get("error")))
        return msg.get("data")

    def output_text(self):
        with self.lock:
            return "".join(self.outputs)

    def close(self):
        try:
            self.send({"op": "leave"})
        except Exception:
            pass
        try:
            self.p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.p.kill()
        self.log.close()


def wait_ready(w):
    return w.wait_for(lambda m: m.get("kind") == "notice" and "sandbox ready" in (m.get("message") or ""), 60)


def lua_long_string(text):
    """A Luau string literal holding text exactly (decimal escapes; no long brackets)."""
    out = ['"']
    for b in text.encode("utf-8", "surrogateescape"):
        c = chr(b)
        if c == '"' or c == "\\":
            out.append("\\" + c)
        elif 32 <= b < 127:
            out.append(c)
        else:
            out.append("\\%03d" % b)  # Luau reads up to 3 decimal digits: always write 3
    out.append('"')
    return "".join(out)


def compile_in_worker(w, lua_text):
    """Compile the .lua with the engine's own compiler (loadstring), in chunks under 2 MiB frames."""
    key = "__corpus_lua_%d" % int(time.time() * 1000)
    raw = lua_text.encode("utf-8", "surrogateescape")
    step = 256 * 1024
    for i in range(0, max(len(raw), 1), step):
        piece = raw[i:i + step].decode("utf-8", "surrogateescape")
        src = "_G[%s] = (_G[%s] or \"\") .. %s" % (json.dumps(key), json.dumps(key), lua_long_string(piece))
        w.send({"op": "execute", "source": src})
    marker = "CORPUS-COMPILE-%s" % key
    src = ("local f, e = loadstring(_G[%s], '=envlog.lua') _G[%s] = nil "
           "print(%s, f ~= nil, (tostring(e):gsub('\\n', ' ')))") % (json.dumps(key), json.dumps(key), json.dumps(marker))
    w.send({"op": "execute", "source": src})
    end = time.time() + 60
    while time.time() < end:
        m = re.search(re.escape(marker) + r" (true|false) ([^\n]*)", w.output_text())
        if m:
            return m.group(1) == "true", m.group(2)
        time.sleep(0.2)
    return None, "compile check timed out"


# Real capitalised globals (Roblox datatypes and libraries, executor libraries):
# luau-analyze doesn't know them, but they are not names the .lua made up.
REAL_CAP_GLOBALS = set("""
Axes BrickColor CatalogSearchParams CFrame Color3 ColorSequence ColorSequenceKeypoint Content DateTime DockWidgetPluginGuiInfo
Drawing Enum Faces FloatCurveKey Font Instance NumberRange NumberSequence NumberSequenceKeypoint OverlapParams PathWaypoint
PhysicalProperties Random Ray RaycastParams Rect Region3 Region3int16 RotationCurveKey SharedTable TweenInfo UDim UDim2
Vector2 Vector2int16 Vector3 Vector3int16 WebSocket Workspace Game Wait Delay Spawn ElapsedTime Version Stats Settings
PluginManager UserSettings DebuggerManager Path2DControlPoint SecurityCapabilities ValueCurveKey
""".split())


def luau_analyze_unknowns(binary, lua_text, tmpdir):
    """Capitalised names the .lua uses but never defines (luau-analyze 'Unknown global'),
    other than real Roblox/executor globals: a local it forgot to bind (Workspace_2),
    a C function written as a bare name (GetService), ... (output review #6)."""
    fd, path = tempfile.mkstemp(suffix=".lua", dir=tmpdir)
    try:
        with os.fdopen(fd, "w", encoding="utf-8", errors="surrogateescape") as f:
            f.write(lua_text)
        out = subprocess.run([binary, path], capture_output=True, text=True, timeout=120).stdout
    except (OSError, subprocess.TimeoutExpired) as e:
        return None, str(e)
    finally:
        os.unlink(path)
    names = set(re.findall(r"Unknown global '([A-Z][A-Za-z0-9_]*)'", out))
    return sorted(n for n in names if n not in REAL_CAP_GLOBALS), None


def fetch_chunked(w, action, run):
    parts, offset, meta = [], 0, None
    for _ in range(10000):
        data = w.live(action, {"run": run, "offset": offset}, timeout=60)
        if meta is None:
            meta = data
        text = data.get("text", "")
        if data.get("enc") == "zstd+b64":
            # The worker puts the frame in "data" ("text" accepted too).
            blob = data.get("data") or text
            text = ""
            raw = subprocess.run(["zstd", "-d", "-q", "-c"], input=base64.b64decode(blob),
                                 stdout=subprocess.PIPE, check=True).stdout
            parts.append(raw)
        else:
            parts.append(text.encode("utf-8", "surrogateescape"))
        if data.get("complete", True):
            break
        nxt = data.get("offset", offset) + data.get("bytes", len(text))
        if nxt <= offset:
            break
        offset = nxt
    return b"".join(parts).decode("utf-8", "replace"), meta or {}


def fake_http(entry):
    fh = dict(entry["fake_http"])
    if "body_file" in fh:
        with open(os.path.join(CORPUS, fh.pop("body_file"))) as f:
            fh["body"] = f.read()
    return fh


def run_envlog(entry, name, source, args, outdir):
    seconds = entry["max_seconds"]
    w = Worker(args.worker, seconds + 60, args.data_root, args.proxy, args.fake_cookie,
               os.path.join(outdir, "worker.envlog.jsonl"))
    res = {"mode": "envlog"}
    try:
        if not wait_ready(w):
            return dict(res, status="error", error="sandbox never became ready")
        run_id = "el_corpus_%s_%d" % (re.sub(r"[^a-z0-9]", "_", name.lower()), os.getpid())
        envlog = {
            "run": run_id, "script_name": name + ".luau", "mode": "sandbox",
            "allow_network": False, "fake_http": fake_http(entry),
            "max_seconds": seconds, "idle_seconds": entry["idle_seconds"], "detail": entry["detail"],
        }
        # ROVE_CORPUS_TRACE=off|normal|deep: the data trace option for every script (envtoggle).
        if os.environ.get("ROVE_CORPUS_TRACE"):
            envlog["trace"] = os.environ["ROVE_CORPUS_TRACE"]
        w.send({"op": "execute", "source": source, "envlog": envlog})
        is_ev = lambda m: m.get("kind") == "live_event" and m.get("event") == "envlog" \
            and (m.get("data") or {}).get("run") == run_id
        started = w.wait_for(lambda m: is_ev(m) and m["data"].get("type") in ("started", "start_failed"), 10)
        if started is None:
            return dict(res, status="unsupported",
                        error="no envlog started/start_failed within 10 s: this worker has no env logger")
        if started["data"]["type"] == "start_failed":
            return dict(res, status="error", error="start_failed: %s" % started["data"].get("error"))
        flags_live = []
        ended = None
        end = time.time() + seconds + 30
        while time.time() < end:
            m = w.wait_for(is_ev, max(0.1, end - time.time()))
            if m is None:
                break
            if m["data"].get("type") == "flag":
                flags_live.append(m["data"].get("flag"))
            if m["data"].get("type") == "ended":
                ended = m["data"]
                break
        if ended is None:
            try:
                w.live("envlog.stop", {"run": run_id})
            except Exception:
                pass
            ended = {"reason": "runner_timeout"}
        res["ended"] = ended
        res["live_flags"] = flags_live
        res["summary"] = w.live("envlog.summary", {"run": run_id})
        lua, lua_meta = fetch_chunked(w, "envlog.lua", run_id)
        js, _ = fetch_chunked(w, "envlog.json", run_id)
        txt, _ = fetch_chunked(w, "envlog.text", run_id)
        with open(os.path.join(outdir, "envlog.lua"), "w") as f:
            f.write(lua)
        with open(os.path.join(outdir, "envlog.json"), "w") as f:
            f.write(js)
        with open(os.path.join(outdir, "envlog.txt"), "w") as f:
            f.write(txt)
        res["lua"], res["text"], res["json_raw"] = lua, txt, js
        res["lua_complete"] = lua_meta.get("complete", True)
        try:
            res["log"] = json.loads(js)
        except ValueError as e:
            res["log"] = None
            res["json_error"] = str(e)
        if entry.get("lua_compiles", True):
            res["compiles"], res["compile_error"] = compile_in_worker(w, lua)
        res["output"] = w.output_text()
        res["status"] = "ran"
        return res
    except Exception as e:  # noqa: BLE001 - report everything
        return dict(res, status="error", error=str(e), output=w.output_text())
    finally:
        w.close()


def run_plain(entry, name, source, args, outdir, stub_network):
    seconds = entry["max_seconds"]
    if stub_network:
        with open(os.path.join(CORPUS, "fixtures", "plain-network-stub.luau")) as f:
            source = f.read() + "\n" + source
    w = Worker(args.worker, seconds + 60, args.data_root, args.proxy, False,
               os.path.join(outdir, "worker.plain.jsonl"))
    res = {"mode": "plain"}
    try:
        if not wait_ready(w):
            return dict(res, status="error", error="sandbox never became ready")
        w.send({"op": "execute", "source": source})
        end = time.time() + seconds + 5
        job_done = None
        quiet_since = time.time()
        last_len = 0
        while time.time() < end:
            time.sleep(0.25)
            with w.lock:
                reps = list(w.runtime)
            for rep in reps:
                for job in rep.get("completed_jobs") or []:
                    if job.get("job_id") == 1:
                        job_done = job
            out_len = len(w.output_text())
            if out_len != last_len:
                last_len, quiet_since = out_len, time.time()
            pending = reps[-1].get("pending_tasks") if reps else None
            if job_done is not None and (pending == 0 or time.time() - quiet_since > entry["idle_seconds"]):
                break
        with w.lock:
            reps = list(w.runtime)
        res["task_errors"] = [e for r in reps for e in (r.get("task_errors") or [])]
        res["job"] = job_done
        res["output"] = w.output_text()
        res["status"] = "ran"
        return res
    except Exception as e:  # noqa: BLE001
        return dict(res, status="error", error=str(e), output=w.output_text())
    finally:
        w.close()


# ---------------------------------------------------------------- checks

def ev_kind(ev):
    k = ev.get("kind")
    return k if isinstance(k, dict) else ev


def all_events(log):
    return (log.get("events") or []) + (log.get("tail") or []) + (log.get("flagged_after_cut") or [])


def callee_names(kind):
    out = set()
    c = kind.get("callee") or {}
    via = c.get("via")
    if via in ("executor", "builtin"):
        for n in (c.get("name"), c.get("alias")):
            if n:
                out.add(n)
    elif via == "method":
        out.add("%s:%s" % (c.get("class"), c.get("method")))
        out.add(":%s" % c.get("method"))
    # pcall(f, ...) / xpcall(f, h, ...): the call is f's too (the worker
    # logs the protected call as pcall with f as its first argument).
    if via == "builtin" and c.get("name") in ("pcall", "xpcall"):
        args = kind.get("args") or []
        f = args[0] if args else None
        if isinstance(f, dict) and f.get("t") == "func" and f.get("name"):
            n = f["name"]
            out.add(n)
            out.add(":%s" % n.split(".")[-1].split(":")[-1])
    return out


def collect(log):
    flags, cats, kinds, callees = set(), set(), set(), set()
    spawns = 0
    for fc in log.get("flags") or []:
        flags.add(fc.get("flag") if isinstance(fc, dict) else fc)
    for ev in all_events(log):
        for f in ev.get("flags") or []:
            flags.add(f)
        if ev.get("cat"):
            cats.add(ev["cat"])
        k = ev_kind(ev)
        stack = [k]
        while stack:
            cur = stack.pop()
            if not isinstance(cur, dict):
                continue
            kinds.add(cur.get("k"))
            if cur.get("k") == "call":
                callees |= callee_names(cur)
            if cur.get("k") == "connect":
                # :Connect / :Once fold into the Connect event.
                how = (cur.get("how") or {}).get("t")
                callees.add({"once": ":Once", "connect_parallel": ":ConnectParallel"}.get(how, ":Connect"))
            if cur.get("k") == "spawn":
                spawns += 1
            if cur.get("k") == "repeat":
                stack.append(cur.get("of"))
    return flags, cats, kinds, callees, spawns


def probe_lines(output, compared_only=True):
    pref = "PROBE|"
    out = {}
    for line in output.splitlines():
        if line.startswith(pref):
            k, _, v = line[len(pref):].partition("=")
            out[k] = v
        elif not compared_only and line.startswith("PROBE~|"):
            k, _, v = line[7:].partition("=")
            out["~" + k] = v
    return out


def check_replay(entry, name, res, args, outdir):
    """replay_output: the .lua with its guard line deleted, run as a script
    (logged the same way), prints what the script printed, line for line."""
    src = "\n".join(l for l in res["lua"].split("\n") if not l.startswith("do return end"))
    rdir = os.path.join(outdir, "replay")
    os.makedirs(rdir, exist_ok=True)
    r = run_envlog(entry, name + "-replay", src, args, rdir)
    if r["status"] != "ran":
        return ["replay run: %s" % r.get("error")]
    keep = lambda out: [l for l in (out or "").splitlines() if not l.startswith("CORPUS-COMPILE-")]
    want, got = keep(res.get("output")), keep(r.get("output"))
    if want != got:
        for i, (a, b) in enumerate(zip(want + [None] * len(got), got + [None] * len(want))):
            if a != b:
                return ["replaying the .lua printed something else at line %d: %r, want %r (%d vs %d lines)" % (i + 1, b, a, len(got), len(want))]
    return []


def check_envlog(entry, res, args, global_forbidden):
    fails, notes = [], []
    log = res.get("log")
    if log is None:
        return ["envlog.json did not parse: %s" % res.get("json_error")], notes
    if log.get("schema") != 1:
        fails.append("schema is %r, want 1" % log.get("schema"))
    flags, cats, kinds, callees, spawns = collect(log)
    want = set(entry.get("flags", []))
    if entry.get("flags_exact"):
        if flags != want:
            fails.append("flags %s, want exactly %s" % (sorted(flags), sorted(want)))
    else:
        miss = want - flags
        if miss:
            fails.append("missing flags %s (got %s)" % (sorted(miss), sorted(flags)))
    bad = set(entry.get("flags_absent", [])) & flags
    if bad:
        fails.append("unexpected flags %s" % sorted(bad))
    miss = set(entry.get("categories", [])) - cats
    if miss:
        fails.append("missing categories %s (got %s)" % (sorted(miss), sorted(cats)))
    bad = set(entry.get("categories_absent", [])) & cats
    if bad:
        fails.append("unexpected categories %s" % sorted(bad))
    miss = set(entry.get("event_kinds", [])) - kinds
    if miss:
        fails.append("missing event kinds %s" % sorted(miss))
    for c in entry.get("callees", []):
        alts = c.split("|")
        if not any(a in callees for a in alts):
            fails.append("no call to %s" % c)
    for c in entry.get("callees_absent", []):
        if c in callees:
            fails.append("unexpected call to %s" % c)
    head = len(log.get("events") or [])
    if "min_events" in entry and head < entry["min_events"]:
        fails.append("head has %d events, want >= %d" % (head, entry["min_events"]))
    if "max_events" in entry and head > entry["max_events"]:
        fails.append("head has %d events, want <= %d" % (head, entry["max_events"]))
    if "spawns_min" in entry and spawns < entry["spawns_min"]:
        fails.append("%d spawn events, want >= %d" % (spawns, entry["spawns_min"]))
    if "threads_min" in entry and len(log.get("threads") or []) < entry["threads_min"]:
        fails.append("%d threads, want >= %d" % (len(log.get("threads") or []), entry["threads_min"]))
    if "chunks_min" in entry and len(log.get("chunks") or []) < entry["chunks_min"]:
        fails.append("%d chunks, want >= %d" % (len(log.get("chunks") or []), entry["chunks_min"]))
    if "cut" in entry and bool(log.get("cut")) != entry["cut"]:
        fails.append("cut is %s, want %s" % (bool(log.get("cut")), entry["cut"]))
    reason = (res.get("ended") or {}).get("reason")
    if reason not in entry["end_reasons"]:
        fails.append("ended %r, want one of %s" % (reason, entry["end_reasons"]))
    lua = res.get("lua") or ""
    lines = lua.split("\n")
    if not lines or not lines[0].startswith("-- Rove env log:"):
        fails.append(".lua line 1 is not the '-- Rove env log:' header")
    if len(lines) < 2 or not lines[1].startswith("do return end"):
        fails.append(".lua line 2 is not the guard 'do return end …'")
    if not res.get("lua_complete", True):
        fails.append(".lua download was not complete")
    for s in entry.get("lua_contains", []):
        alts = s.split("||")
        if not any(a in lua for a in alts):
            fails.append(".lua lacks %r" % s)
    if "lua_max_bytes" in entry and len(lua.encode("utf-8", "surrogateescape")) > entry["lua_max_bytes"]:
        fails.append(".lua is %d bytes, want <= %d" % (len(lua), entry["lua_max_bytes"]))
    if "json_max_bytes" in entry and len(res.get("json_raw") or "") > entry["json_max_bytes"]:
        fails.append("JSON is %d bytes, want <= %d" % (len(res.get("json_raw") or ""), entry["json_max_bytes"]))
    for want_ok in entry.get("callees_not_errored", []):
        for ev in all_events(log):
            k = ev_kind(ev)
            if k.get("k") == "call" and want_ok in callee_names(k) and ev.get("errored"):
                fails.append("%s call at seq %s marked errored: %s" % (want_ok, ev.get("seq"), str(ev.get("errored"))[:80]))
                break
    for s in entry.get("lua_not_contains", []):
        if s in lua:
            fails.append(".lua contains %r" % s)
    # Structure checks (where a statement lands, its indent): re.M, so ^ is a line start.
    for rx in entry.get("lua_regex", []):
        if not re.search(rx, lua, re.M):
            fails.append(".lua does not match %r" % rx)
    for rx in entry.get("lua_not_regex", []):
        m = re.search(rx, lua, re.M)
        if m:
            fails.append(".lua matches %r: %r" % (rx, m.group(0)[:120]))
    # What the script printed (the runtime output, not the log): each a whole line's start.
    out_lines = (res.get("output") or "").splitlines()
    for s in entry.get("output_contains", []):
        if not any(l.startswith(s) for l in out_lines):
            fails.append("output lacks a line starting %r" % s)
    for s in entry.get("output_not_contains", []):
        if any(l.startswith(s) for l in out_lines):
            fails.append("output has a line starting %r" % s)
    js = res.get("json_raw") or ""
    for s in entry.get("json_contains", []):
        if s not in js:
            fails.append("JSON lacks %r" % s)
    forbidden = list(global_forbidden) + entry.get("json_not_contains", [])
    if args.fake_cookie:
        forbidden += entry.get("leak_with_seam", [])
    for s in forbidden:
        for label, blob in (("JSON", js), (".lua", lua), ("text", res.get("text") or "")):
            if s in blob:
                fails.append("%s leaks %r" % (label, s[:40]))
    if entry.get("lua_compiles", True):
        if res.get("compiles") is not True:
            fails.append(".lua does not compile: %s" % res.get("compile_error"))
    if args.luau_analyze and lua:
        bad, err = luau_analyze_unknowns(args.luau_analyze, lua, args.out)
        if err:
            notes.append("luau-analyze: %s" % err)
        elif bad:
            fails.append(".lua uses undefined names: %s" % ", ".join(bad[:8]))
    for k, v in (entry.get("probes") or {}).items():
        got = probe_lines(res.get("output", "")).get(k)
        if got != v:
            fails.append("probe %s = %r, want %r" % (k, got, v))
    notes.append("head=%d flags=%s cats=%s reason=%s" % (head, ",".join(sorted(flags)), ",".join(sorted(cats)), reason))
    return fails, notes


def check_plain(entry, res):
    fails = []
    job = res.get("job")
    errs = list(res.get("task_errors") or [])
    if job is None:
        if not entry.get("slow") and not entry.get("plain_errors_ok"):
            fails.append("job 1 did not finish in %ss" % entry["max_seconds"])
    elif not job.get("ok"):
        err = str(job.get("error"))
        if "syntax" in err.lower() or "Incomplete statement" in err or "Expected" in err:
            fails.append("syntax error: %s" % err.splitlines()[0])
        elif not (entry.get("plain_expect_error") and re.search(entry["plain_expect_error"], err)) \
                and not entry.get("plain_errors_ok"):
            fails.append("uncaught error: %s" % err.splitlines()[0])
    if errs and not entry.get("plain_errors_ok"):
        unexpected = [e for e in errs if not (entry.get("plain_expect_error")
                                              and re.search(entry["plain_expect_error"], json.dumps(e)))]
        if unexpected:
            fails.append("task errors: %s" % json.dumps(unexpected)[:300])
    return fails


# ---------------------------------------------------------------- main

def load_expected(path):
    with open(path) as f:
        exp = json.load(f)
    defaults = exp.get("defaults", {})
    entries = {}
    for name, e in exp["scripts"].items():
        merged = dict(defaults)
        merged.update(e)
        entries[name] = merged
    return exp, entries


def validate(exp, entries):
    problems = []
    scripts = sorted(f[:-5] for f in os.listdir(os.path.join(CORPUS, "scripts")) if f.endswith(".luau"))
    for s in scripts:
        if s not in exp["scripts"]:
            problems.append("%s: no expected.json entry" % s)
    for name, e in exp["scripts"].items():
        if name not in scripts:
            problems.append("%s: entry without a script" % name)
        for k in e:
            if k not in ENTRY_KEYS:
                problems.append("%s: unknown key %s" % (name, k))
        for f in e.get("flags", []) + e.get("flags_absent", []):
            if f not in FLAGS:
                problems.append("%s: unknown flag %s" % (name, f))
        for c in e.get("categories", []) + e.get("categories_absent", []):
            if c not in CATEGORIES:
                problems.append("%s: unknown category %s" % (name, c))
        for k in e.get("event_kinds", []):
            if k not in KINDS:
                problems.append("%s: unknown event kind %s" % (name, k))
        for r in entries[name].get("end_reasons", []):
            if r not in END_REASONS:
                problems.append("%s: unknown end reason %s" % (name, r))
        if not e.get("notes"):
            problems.append("%s: no notes" % name)
        if e.get("kind") not in ("realistic", "surface", "hostile"):
            problems.append("%s: kind must be realistic/surface/hostile" % name)
        if set(e.get("flags", [])) & set(e.get("flags_absent", [])):
            problems.append("%s: a flag is both wanted and absent" % name)
    return problems


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--worker", default=os.environ.get("ROVE_WORKER"))
    ap.add_argument("--mode", choices=["envlog", "plain", "both", "validate"], default="envlog")
    ap.add_argument("--only", action="append", default=[], help="glob on script names (repeatable)")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out", default=os.path.join(CORPUS, "out"))
    ap.add_argument("--data-root", default=os.environ.get("ROVE_DATA_ROOT", os.path.expanduser("~/rove-upstream/data")))
    # On by default (the cookie-redaction checks are the point of the corpus);
    # --no-fake-cookie runs without the seeded cookie.
    ap.add_argument("--fake-cookie", dest="fake_cookie", action="store_true", default=True,
                    help="seed ROVE_ENVLOG_TEST_COOKIE and check the leak_with_seam strings too (default)")
    ap.add_argument("--no-fake-cookie", dest="fake_cookie", action="store_false")
    ap.add_argument("--luau-analyze", default=os.environ.get("LUAU_ANALYZE") or next(
        (c for c in (os.path.expanduser("~/relcheck/tovek-v3/luau-dl/bin/luau-analyze"),) if os.path.exists(c)), ""),
        help="luau-analyze binary: fail a .lua that uses names it never defines ('' to skip)")
    ap.add_argument("--include-slow", action="store_true")
    ap.add_argument("--list", action="store_true")
    args = ap.parse_args()

    exp, entries = load_expected(os.path.join(CORPUS, "expected.json"))
    problems = validate(exp, entries)
    if args.mode == "validate" or args.list:
        if args.list:
            for n, e in sorted(entries.items()):
                print("%-34s %-9s %-14s %s" % (n, e.get("kind"), e.get("group"), ",".join(e.get("flags", [])) or "-"))
        for p in problems:
            print("INVALID", p)
        print("%d scripts, %d problems" % (len(entries), len(problems)))
        return 1 if problems else 0
    if problems:
        for p in problems:
            print("INVALID", p)
        return 1
    if not args.worker or not os.access(args.worker, os.X_OK):
        print("need --worker PATH (or ROVE_WORKER) to an embedded-worker rove-terminal build")
        return 2
    args.proxy = os.path.join(CORPUS, "fixtures", "dead-proxy.txt")
    os.chmod(args.proxy, 0o600)
    names = sorted(entries)
    if args.only:
        names = [n for n in names if any(fnmatch.fnmatch(n, g) for g in args.only)]
    if not args.include_slow:
        names = [n for n in names if not entries[n].get("slow")]
    os.makedirs(args.out, exist_ok=True)
    global_forbidden = exp.get("always_forbidden", [])

    def one(name):
        e = entries[name]
        with open(os.path.join(CORPUS, "scripts", name + ".luau")) as f:
            source = f.read()
        outdir = os.path.join(args.out, name)
        os.makedirs(outdir, exist_ok=True)
        t0 = time.time()
        result = {"name": name, "fails": [], "notes": []}
        if args.mode in ("envlog", "both"):
            r = run_envlog(e, name, source, args, outdir)
            result["envlog_status"] = r["status"]
            if r["status"] == "ran":
                f, n = check_envlog(e, r, args, global_forbidden)
                result["fails"] += f
                result["notes"] += n
                result["probes"] = probe_lines(r.get("output", ""), compared_only=False)
                if e.get("replay_output") and r.get("lua"):
                    result["fails"] += check_replay(e, name, r, args, outdir)
            elif r["status"] == "unsupported":
                result["notes"].append(r["error"])
            else:
                result["fails"].append("envlog run: %s" % r.get("error"))
        if args.mode == "plain" or (args.mode == "both" and e.get("compare_plain")):
            if e.get("skip_plain") and args.mode == "plain":
                result["notes"].append("plain run skipped (skip_plain)")
            else:
                r = run_plain(e, name, source, args, outdir, stub_network=args.mode == "plain")
                if r["status"] != "ran":
                    result["fails"].append("plain run: %s" % r.get("error"))
                else:
                    if args.mode == "plain":
                        result["fails"] += check_plain(e, r)
                    plain_probes = probe_lines(r.get("output", ""))
                    if args.mode == "both" and result.get("envlog_status") == "ran":
                        logged = {k: v for k, v in (result.get("probes") or {}).items() if not k.startswith("~")}
                        if logged != plain_probes:
                            diff = sorted(k for k in set(logged) | set(plain_probes) if logged.get(k) != plain_probes.get(k))
                            result["fails"].append("probe output differs from the plain run: %s" % ", ".join(diff[:20]))
                    result["plain_output_tail"] = r.get("output", "")[-600:]
                    with open(os.path.join(outdir, "plain_output.txt"), "w") as f:
                        f.write(r.get("output", ""))
        result["seconds"] = round(time.time() - t0, 1)
        if result.get("envlog_status") == "unsupported" and not result["fails"]:
            result["status"] = "SKIP"
        else:
            result["status"] = "FAIL" if result["fails"] else "PASS"
        with open(os.path.join(outdir, "result.json"), "w") as f:
            json.dump(result, f, indent=1)
        line = "%-5s %-34s %5.1fs" % (result["status"], name, result["seconds"])
        print(line + ("" if not result["fails"] else "\n      - " + "\n      - ".join(result["fails"])), flush=True)
        return result

    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as ex:
        results = list(ex.map(one, names))
    counts = {s: sum(1 for r in results if r["status"] == s) for s in ("PASS", "FAIL", "SKIP")}
    summary = {"mode": args.mode, "worker": args.worker, "counts": counts,
               "results": {r["name"]: {k: r[k] for k in ("status", "fails", "notes", "seconds")} for r in results}}
    with open(os.path.join(args.out, "summary.json"), "w") as f:
        json.dump(summary, f, indent=1)
    print("\n%d PASS, %d FAIL, %d SKIP  (mode %s; outputs in %s)" % (counts["PASS"], counts["FAIL"], counts["SKIP"], args.mode, args.out))
    if counts["SKIP"] and not counts["PASS"] and not counts["FAIL"]:
        return 2
    return 1 if counts["FAIL"] else 0


if __name__ == "__main__":
    sys.exit(main())
