#!/usr/bin/env python3
"""A stand-in worker for testing the corpus runner itself (tools/run-corpus.sh --worker
tools/mock_worker.py). It speaks the worker's JSON-lines protocol and the envlog contract of
DESIGN.md §3.8/§9 just enough: sandbox-ready notice, execute(+envlog) -> started/ended events,
envlog.summary/lua/json (zstd+b64)/text, and plain executes answered as runtime output (the
runner's .lua compile check). The log it returns comes from tools/mock_log.json when the
script name matches a key there, else an empty log, so the runner's checks can be tested
both ways. It runs no Luau.
"""
import base64, json, os, re, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def empty_log(run, name):
    return {"schema": 1, "run": run, "script": {"name": name, "size": 0, "sha256": "", "source_shown": True},
            "mode": {"t": "sandbox", "allow_network": False, "fake_status": 200}, "started_unix_ms": 0,
            "duration_us": 0, "threads": [], "chunks": [], "events": [], "tail": [], "flagged_after_cut": [],
            "cut": None, "counters": {}, "flags": [], "state": {"t": "ended", "reason": "idle"}}


def main():
    mocks = {}
    path = os.path.join(HERE, "mock_log.json")
    if os.path.exists(path):
        with open(path) as f:
            mocks = json.load(f)
    out({"kind": "notice", "message": "Local sandbox ready. Mock worker; no Luau."})
    store = {}
    job = 0
    for raw in sys.stdin:
        try:
            msg = json.loads(raw)
        except ValueError:
            continue
        op = msg.get("op")
        if op == "leave":
            break
        if op == "execute":
            job += 1
            el = msg.get("envlog")
            if el:
                name = el["script_name"].rsplit(".", 1)[0]
                mock = mocks.get(name, {})
                log = dict(empty_log(el["run"], el["script_name"]), **mock.get("log", {}))
                lua = mock.get("lua", "-- Rove env log: %s, sandbox, sandbox, mock\ndo return end -- Rove: this file is a log; delete this line to run it\n" % el["script_name"])
                store[el["run"]] = {"log": log, "lua": lua, "text": "mock text\n"}
                out({"kind": "live_event", "event": "envlog", "data": {"type": "started", "run": el["run"], "mode": "sandbox", "tid": 1}})
                out({"kind": "runtime", "reply": {"job_id": job, "output": mock.get("output", ""), "completed_jobs": [], "pending_tasks": 0}})
                time.sleep(0.05)
                out({"kind": "live_event", "event": "envlog", "data": {"type": "ended", "run": el["run"], "reason": mock.get("reason", "idle")}})
            else:
                src = msg.get("source", "")
                output = ""
                m = re.search(r'print\("(CORPUS-COMPILE-[^"]+)"', src)
                if m:
                    output = "%s true nil\n" % m.group(1)
                out({"kind": "runtime", "reply": {"job_id": job, "output": output, "pending_tasks": 0,
                                                  "completed_jobs": [{"job_id": job, "ok": True, "completed": True}]}})
        elif op == "live":
            rid, action, args = msg.get("id"), msg.get("action"), msg.get("args") or {}
            run = store.get(args.get("run"))
            if run is None:
                out({"kind": "live_reply", "id": rid, "ok": False, "error": "run not found"})
                continue
            if action == "envlog.summary":
                data = {"state": "ended", "events": len(run["log"]["events"])}
            elif action == "envlog.json":
                raw_json = json.dumps(run["log"]).encode()
                z = subprocess.run(["zstd", "-q", "-c"], input=raw_json, stdout=subprocess.PIPE, check=True).stdout
                data = {"text": base64.b64encode(z).decode(), "enc": "zstd+b64", "bytes": len(raw_json), "offset": 0, "complete": True}
            elif action in ("envlog.lua", "envlog.text"):
                text = run["lua" if action == "envlog.lua" else "text"]
                data = {"text": text, "bytes": len(text.encode()), "offset": 0, "complete": True}
            elif action == "envlog.stop":
                data = {"state": "ended"}
            else:
                out({"kind": "live_reply", "id": rid, "ok": False, "error": "unknown action"})
                continue
            out({"kind": "live_reply", "id": rid, "ok": True, "data": data})


if __name__ == "__main__":
    main()
