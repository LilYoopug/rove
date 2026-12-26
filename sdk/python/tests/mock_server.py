"""An in-process mock of the Rove API (HTTP + WebSocket) for the unit tests.

It follows the API's documented behaviour (routes, status codes, error
bodies, scopes, ``Retry-After``, the event stream's messages) closely enough
to exercise every SDK method, and lets a test inject faults: error answers,
dropped connections, slow answers, server pings, fragmented and refused
WebSocket handshakes. Its WebSocket framing is written here, separately from
the SDK's, so the two check each other.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import queue
import re
import select
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable, Dict, List, Optional, Tuple
from urllib.parse import parse_qs, urlsplit

KEY = "rove_0123456789ab_" + "A" * 43
READ_ONLY_KEY = "rove_ba9876543210_" + "B" * 43
GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def now_ms() -> int:
    return int(time.time() * 1000)


def client_view(cid: int, *, sandbox: bool = True, state: str = "ready", status: Optional[str] = None, place: Optional[int] = None,
                job: Optional[str] = None, ended: bool = False, label: Optional[str] = None) -> Dict[str, Any]:
    status = status or ("sandbox" if sandbox and state == "ready" else ("ended" if ended else "starting"))
    return {
        "id": cid,
        "label": label or ("sandbox" if sandbox else "Main"),
        "sandbox": sandbox,
        "state": state,
        "status": status,
        "phase": "sandbox" if sandbox else "connected",
        "luau_ready": state == "ready",
        "account": None if sandbox else {"id": "a" * 32, "user_id": 42, "user_name": "builder_ana", "display_name": "Ana"},
        "game": {"place_id": place, "job_id": job, "name": "Local sandbox" if sandbox else None, "private": False},
        "started_at": now_ms(),
        "connected_at": None,
        "ended_at": now_ms() if ended else None,
        "end_reason": "Left the game" if ended else None,
        "rejoin_at": None,
        "memory_bytes": 123456789,
        "cpu_percent": 1.5,
        "ping_ms": None,
    }


class Fault:
    """An injected answer for the next matching requests."""

    def __init__(self, method: str, path: str, *, times: int = 1, status: int = 500, body: Any = None, headers: Optional[Dict[str, str]] = None,
                 drop: bool = False, delay: float = 0.0, raw: Optional[bytes] = None, after: bool = False) -> None:
        self.method, self.path, self.times = method, path, times
        self.status, self.body, self.headers = status, body, headers or {}
        self.drop, self.delay, self.raw = drop, delay, raw
        self.after = after  # with drop: do what was asked first, then drop the connection (the answer is lost)

    def matches(self, method: str, path: str) -> bool:
        return self.times > 0 and (self.method in ("*", method)) and (path == self.path or (self.path.endswith("*") and path.startswith(self.path[:-1])))


def error_body(code: str, message: str, retry_after: Optional[int] = None) -> Dict[str, Any]:
    err: Dict[str, Any] = {"code": code, "message": message}
    if retry_after is not None:
        err["retry_after"] = retry_after
    return {"error": err}


# ---------- server-side WebSocket framing (independent of the SDK) ----------

def ws_frame(opcode: int, payload: bytes, fin: bool = True, rsv: int = 0, mask: Optional[bytes] = None) -> bytes:
    first = (0x80 if fin else 0) | (rsv << 4) | opcode
    n = len(payload)
    if n <= 125:
        head = struct.pack("!BB", first, n | (0x80 if mask else 0))
    elif n <= 0xFFFF:
        head = struct.pack("!BBH", first, 126 | (0x80 if mask else 0), n)
    else:
        head = struct.pack("!BBQ", first, 127 | (0x80 if mask else 0), n)
    if mask:
        payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        return head + mask + payload
    return head + payload


class ClientFrames:
    """Parses frames from the client (which must be masked)."""

    def __init__(self) -> None:
        self.buf = b""
        self.unmasked_seen = False

    def feed(self, data: bytes) -> List[Tuple[bool, int, bytes]]:
        self.buf += data
        out = []
        while True:
            if len(self.buf) < 2:
                return out
            b0, b1 = self.buf[0], self.buf[1]
            masked = bool(b1 & 0x80)
            n = b1 & 0x7F
            pos = 2
            if n == 126:
                if len(self.buf) < 4:
                    return out
                n = struct.unpack("!H", self.buf[2:4])[0]
                pos = 4
            elif n == 127:
                if len(self.buf) < 10:
                    return out
                n = struct.unpack("!Q", self.buf[2:10])[0]
                pos = 10
            if not masked:
                self.unmasked_seen = True
                key = b"\0\0\0\0"
            else:
                if len(self.buf) < pos + 4:
                    return out
                key = self.buf[pos:pos + 4]
                pos += 4
            if len(self.buf) < pos + n:
                return out
            payload = bytes(b ^ key[i % 4] for i, b in enumerate(self.buf[pos:pos + n]))
            self.buf = self.buf[pos + n:]
            out.append((bool(b0 & 0x80), b0 & 0x0F, payload))


class Socket:
    """One accepted event-stream connection."""

    def __init__(self, mock: "MockRove", conn: socket.socket, query: Dict[str, str]) -> None:
        self.mock = mock
        self.conn = conn
        self.query = query
        self.outbox: "queue.Queue[Optional[bytes]]" = queue.Queue()
        self.received: List[Any] = []
        self.pongs: List[bytes] = []
        self.client_close: Optional[bytes] = None
        self.closed = threading.Event()
        self.parser = ClientFrames()

    def send_json(self, value: Dict[str, Any]) -> None:
        value = dict(value)
        value.setdefault("at", now_ms())
        self.outbox.put(ws_frame(0x1, json.dumps(value).encode()))

    def send_raw(self, data: bytes) -> None:
        self.outbox.put(data)

    def drop(self) -> None:
        self.outbox.put(None)

    def run(self) -> None:
        conn = self.conn
        frag: List[bytes] = []
        try:
            while not self.closed.is_set():
                try:
                    while True:
                        item = self.outbox.get_nowait()
                        if item is None:
                            conn.shutdown(socket.SHUT_RDWR)
                            return
                        conn.sendall(item)
                except queue.Empty:
                    pass
                ready, _, _ = select.select([conn], [], [], 0.02)
                if not ready:
                    continue
                data = conn.recv(65536)
                if not data:
                    return
                for fin, op, payload in self.parser.feed(data):
                    if op == 0x8:
                        self.client_close = payload
                        if self.mock.reply_to_close:
                            conn.sendall(ws_frame(0x8, b""))  # Rove closes with no code
                        return
                    if op == 0x9:
                        conn.sendall(ws_frame(0xA, payload))
                    elif op == 0xA:
                        self.pongs.append(payload)
                    elif op in (0x1, 0x0):
                        frag.append(payload)
                        if not fin:
                            continue
                        text = b"".join(frag).decode("utf-8")
                        frag = []
                        self.received.append(text)
                        try:
                            msg = json.loads(text)
                        except ValueError:
                            msg = None
                        if text.strip() == "ping" or (isinstance(msg, dict) and msg.get("type") == "ping"):
                            self.mock.pings_received += 1
                            if self.mock.answer_pings:
                                self.send_json({"type": "pong"})
        except OSError:
            return
        finally:
            self.closed.set()
            with self.mock.lock:
                if self in self.mock.sockets:
                    self.mock.sockets.remove(self)
            try:
                conn.close()
            except OSError:
                pass


class MockRove:
    """The mock API's state and controls."""

    def __init__(self) -> None:
        self.lock = threading.RLock()
        self.keys: Dict[str, Dict[str, Any]] = {
            KEY: {"id": "0123456789ab", "name": "test key", "scopes": ["read", "control", "execute", "accounts"], "created": 1765000000000},
            READ_ONLY_KEY: {"id": "ba9876543210", "name": "read only", "scopes": ["read"], "created": 1765000000001},
        }
        self.clients: Dict[int, Dict[str, Any]] = {}
        self.next_client = 1
        self.jobs: Dict[str, Dict[str, Any]] = {}
        self.job_polls: Dict[str, int] = {}
        self.job_running_polls = 0
        self.lines: List[Dict[str, Any]] = []
        self.seq = 0
        self.accounts: List[Dict[str, Any]] = [
            {"id": "a" * 32, "label": "Main", "user_id": 42, "user_name": "builder_ana", "display_name": "Ana", "alias": "Main", "group": "", "favorite": True, "status": "valid"},
            {"id": "b" * 32, "label": "Alt", "user_id": 43, "user_name": "alt_bob", "display_name": "Bob", "alias": "Alt", "group": "farm", "favorite": False, "status": "valid"},
            {"id": "c" * 32, "label": "Old", "user_id": 44, "user_name": "old_carl", "display_name": "Carl", "alias": "Old", "group": "", "favorite": False, "status": "expired"},
        ]
        self.webhooks: List[Dict[str, Any]] = []
        self.session = "active"  # active | ended | not_linked
        self.requests: List[Dict[str, Any]] = []
        self.faults: List[Fault] = []
        self.sockets: List[Socket] = []
        self.socket_limit = 3
        self.ws_refusals: List[Tuple[int, Dict[str, Any], Dict[str, str]]] = []
        self.on_execute: Optional[Callable[[str, int], Dict[str, Any]]] = None
        self.mcp_calls: List[Dict[str, Any]] = []
        self.answer_pings = True
        self.reply_to_close = True
        self.pings_received = 0
        self.connections = 0
        self.server: Optional[ThreadingHTTPServer] = None

    # ---------- controls ----------

    def fail(self, method: str, path: str, **kw: Any) -> Fault:
        fault = Fault(method, path, **kw)
        with self.lock:
            self.faults.append(fault)
        return fault

    def add_line(self, client: int, text: str, level: str = "print", repeat: Optional[int] = None) -> Dict[str, Any]:
        with self.lock:
            self.seq += 1
            line = {"seq": self.seq, "client": client, "ts": now_ms(), "level": level, "text": text}
            if repeat:
                line["repeat"] = repeat
            self.lines.append(line)
            return line

    def broadcast(self, value: Dict[str, Any]) -> None:
        for s in list(self.sockets):
            s.send_json(value)

    def drop_sockets(self) -> None:
        for s in list(self.sockets):
            s.drop()

    def wait_sockets(self, n: int, timeout: float = 5.0) -> List[Socket]:
        end = time.time() + timeout
        while time.time() < end:
            with self.lock:
                if len(self.sockets) >= n:
                    return list(self.sockets)
            time.sleep(0.01)
        raise AssertionError(f"expected {n} sockets, have {len(self.sockets)}")

    def requests_to(self, method: str, path: str) -> List[Dict[str, Any]]:
        return [r for r in self.requests if r["method"] == method and r["path"] == path]

    # ---------- request handling ----------

    def take_fault(self, method: str, path: str) -> Optional[Fault]:
        with self.lock:
            for fault in self.faults:
                if fault.matches(method, path):
                    fault.times -= 1
                    return fault
        return None

    def auth(self, headers: Dict[str, str], query: Dict[str, str], events: bool = False) -> Tuple[Optional[Dict[str, Any]], Optional[Tuple[int, Any, Dict[str, str]]]]:
        header = headers.get("authorization")
        token = None
        if header is not None:
            if header.startswith("Bearer ") or header.startswith("bearer "):
                token = header[7:].strip()
        elif events:
            token = query.get("token")
        if not token:
            return None, (401, error_body("unauthorized", "Send your API key as: Authorization: Bearer rove_..."), {})
        key = self.keys.get(token)
        if key is None:
            return None, (401, error_body("unauthorized", "That API key isn't valid (revoked, or mistyped)"), {})
        return key, None

    def session_check(self) -> Optional[Tuple[int, Any, Dict[str, str]]]:
        if self.session == "ended":
            self.session = "not_linked"
            return 409, error_body("session_ended", "Your Rove session ended (no tab open and no API use for a while). Open play.rove.wtf signed in with Discord to start a new one."), {}
        if self.session == "not_linked":
            return 409, error_body("not_linked", "Your Discord account isn't linked to a Rove session. Open play.rove.wtf and sign in with Discord; API calls then act on that session."), {}
        return None

    def handle(self, method: str, path: str, query: Dict[str, str], headers: Dict[str, str], body: bytes) -> Tuple[int, Any, Dict[str, str]]:
        p = path[len("/api/v1"):] if path.startswith("/api/v1") else path
        if path == "/api/v1":
            return 200, {"name": "Rove API", "version": 1, "docs": "https://docs.rove.wtf/rove-api"}, {}
        if path.endswith("/") and path.startswith("/api/v1"):
            return 404, b"", {}
        key, refusal = self.auth(headers, query)
        if refusal:
            return refusal
        try:
            data = json.loads(body.decode() or "{}") if body.strip() else {}
        except ValueError as exc:
            return 400, error_body("bad_request", f"The body isn't valid JSON: {exc}"), {}
        if not isinstance(data, dict):
            return 400, error_body("bad_request", "The body must be a JSON object"), {}

        def need(scope: str) -> Optional[Tuple[int, Any, Dict[str, str]]]:
            if scope not in key["scopes"]:
                return 403, error_body("missing_scope", f'This key doesn\'t have the "{scope}" scope. Make a key with it in Settings → API keys on play.rove.wtf.'), {}
            return None

        route = (method, p)
        if route == ("GET", "/status"):
            if (r := need("read")):
                return r
            if self.session != "active":
                self.session = "not_linked"
                session = {"linked": False, "active": False}
            else:
                running = sum(1 for c in self.clients.values() if c["ended_at"] is None)
                session = {"linked": True, "active": True, "clients": len(self.clients), "running": running, "max_clients": 3, "idle_minutes": 10}
            k = dict(key, hint=f"rove_{key['id']}_…")
            return 200, {"key": k, "user": {"discord_id": "123456789012345678", "name": "tester"}, "session": session, "server": {"clients": 0, "max_clients": 20}}, {}
        if p.startswith("/webhooks"):
            if (r := need("read")):
                return r
            return self.webhook_route(method, p, data)
        if p.startswith("/jobs/") and method == "GET":
            if (r := need("execute")):
                return r
            job = self.jobs.get(p[len("/jobs/"):])
            if job is None:
                return 404, error_body("job_not_found", "No such job (job results are kept for 15 minutes, on the server that ran them)"), {}
            left = self.job_polls.get(job["job"], 0)
            if left > 0:
                self.job_polls[job["job"]] = left - 1
                running = dict(job, state="running", finished=None, clients=[dict(c, status="running", values=[], output=[]) for c in job["clients"]])
                return 202, running, {}
            return 200, job, {}
        scope = {"GET": "read"}.get(method, "control")
        if p == "/execute":
            scope = "execute"
        if p == "/accounts":
            scope = "accounts"
        if p == "/logs":
            scope = "read"
        if (r := need(scope)):
            return r
        if (r := self.session_check()):
            return r
        if route == ("GET", "/clients"):
            return 200, {"clients": [self.clients[i] for i in sorted(self.clients)]}, {}
        m = re.fullmatch(r"/clients/([^/]+)(/stop|/rejoin)?", p)
        if m and not (method == "POST" and m.group(1) == "stop" and not m.group(2)):
            raw_id = m.group(1)
            if not raw_id.isdigit():
                return 400, error_body("bad_request", "A client id is a number, like 3"), {}
            cid = int(raw_id)
            client = self.clients.get(cid)
            if client is None:
                return 404, error_body("client_not_found", f"You have no client {cid}"), {}
            if m.group(2) == "/stop" and method == "POST":
                self.end_client(cid)
                return 200, {"stopping": [cid]}, {}
            if m.group(2) == "/rejoin" and method == "POST":
                if client["sandbox"]:
                    return 422, error_body("rejected", "A sandbox doesn't join servers; launch a new one"), {}
                self.end_client(cid)
                new = self.new_client(sandbox=False, place=client["game"]["place_id"], job=client["game"]["job_id"] if data.get("same_server", True) else None)
                return 202, {"batch": "0123456789", "replaces": cid, "same_server": data.get("same_server", True) is not False, "clients": [new]}, {}
            if method == "GET" and not m.group(2):
                return 200, {"client": client}, {}
            if method == "DELETE" and not m.group(2):
                if client["ended_at"] is None:
                    return 409, error_body("client_running", "That client is still running; stop it first"), {}
                del self.clients[cid]
                return 204, b"", {}
            return 405, b"", {"allow": "GET,HEAD,DELETE"}
        if route == ("POST", "/clients"):
            return self.launch(data)
        if route == ("POST", "/clients/stop"):
            which = data.get("clients")
            if which == "all":
                ids = [i for i, c in self.clients.items() if c["ended_at"] is None]
                if not ids:
                    return 409, error_body("no_clients", "None of your clients is running"), {}
            elif isinstance(which, list) and which and all(isinstance(i, int) for i in which):
                ids = which
                for i in ids:
                    if i not in self.clients:
                        return 404, error_body("client_not_found", f"You have no client {i}"), {}
            else:
                return 400, error_body("bad_request", 'Say which clients: "clients": [1, 2] or "all"'), {}
            for i in ids:
                self.end_client(i)
            return 200, {"stopping": ids}, {}
        if route == ("POST", "/execute"):
            return self.execute(data)
        if route == ("GET", "/logs"):
            return self.logs(query)
        if route == ("GET", "/accounts"):
            return 200, {"accounts": self.accounts}, {}
        return 404, error_body("not_found", "There's no such API endpoint. See https://docs.rove.wtf/rove-api"), {}

    def new_client(self, *, sandbox: bool, place: Optional[int] = None, job: Optional[str] = None) -> Dict[str, Any]:
        with self.lock:
            cid = self.next_client
            self.next_client += 1
            client = client_view(cid, sandbox=sandbox, place=place, job=job, state="ready")
            self.clients[cid] = client
        self.broadcast({"type": "client", "change": "added", "client": client})
        return client

    def end_client(self, cid: int) -> None:
        client = self.clients[cid]
        if client.get("rejoin_at") is not None:  # stopping one that waits to rejoin cancels the rejoin
            client.update(state="ended", rejoin_at=None)
            self.broadcast({"type": "client", "change": "updated", "client": client})
        if client["ended_at"] is None:
            client.update(state="ended", status="ended", luau_ready=False, ended_at=now_ms(), end_reason="Left the game")
            self.broadcast({"type": "client", "change": "ended", "client": client})

    def launch(self, data: Dict[str, Any]) -> Tuple[int, Any, Dict[str, str]]:
        sandbox = data.get("sandbox")
        count = 1 if sandbox is True else (sandbox if isinstance(sandbox, int) and not isinstance(sandbox, bool) else 0)
        if count:
            if count > 3:
                return 422, error_body("rejected", "Rove on the web runs up to 3 clients per visitor; you have 0 running"), {}
            made = [self.new_client(sandbox=True) for _ in range(count)]
            self.broadcast({"type": "batch", "batch": {"id": "abcdef0123", "total": count, "launched": count, "failed": 0, "done": True, "cancelled": False, "current": "", "note": ""}})
            return 202, {"batch": "abcdef0123", "expected": count, "clients": made, "note": "Clients take 10-60 seconds to join. Watch GET /clients or the event stream."}, {}
        if not isinstance(data.get("place_id"), int):
            return 400, error_body("bad_request", "Say which game: place_id (or sandbox: true)"), {}
        names = [data["account"]] if "account" in data else data.get("accounts") or []
        if not names:
            return 400, error_body("bad_request", 'Say which account: "account": "<label or user id>"'), {}
        made = [self.new_client(sandbox=False, place=data["place_id"], job=data.get("job_id")) for _ in names]
        return 202, {"batch": "fedcba9876", "expected": len(names), "clients": made, "note": "Clients take 10-60 seconds to join. Watch GET /clients or the event stream."}, {}

    def execute(self, data: Dict[str, Any]) -> Tuple[int, Any, Dict[str, str]]:
        source = data.get("source")
        if not isinstance(source, str):
            return 400, error_body("bad_request", 'Send the Luau to run as "source"'), {}
        which = data.get("clients", data.get("client"))
        if which == "all":
            ids = [i for i, c in self.clients.items() if c["ended_at"] is None]
            if not ids:
                return 409, error_body("no_clients", "None of your clients is running"), {}
        elif isinstance(which, int):
            ids = [which]
        elif isinstance(which, list) and which:
            ids = which
        else:
            return 400, error_body("bad_request", 'Say which clients: "clients": [1, 2] or "all"'), {}
        for i in ids:
            if i not in self.clients:
                return 404, error_body("client_not_found", f"You have no client {i}"), {}
        runs = []
        for i in ids:
            run = {"client": i, "status": "ok", "values": [], "error": None, "output": [], "output_truncated": False}
            if self.on_execute:
                run.update(self.on_execute(source, i))
            runs.append(run)
        job_id = "job_" + os.urandom(8).hex()
        job = {"job": job_id, "state": "done", "created": now_ms(), "finished": now_ms(), "clients": runs}
        self.jobs[job_id] = job
        if self.job_running_polls:
            self.job_polls[job_id] = self.job_running_polls
        self.broadcast({"type": "job", "job": job})
        if data.get("wait") is False or self.job_running_polls:
            running = dict(job, state="running", finished=None, clients=[dict(r, status="running", values=[], output=[]) for r in runs])
            return 202, running, {}
        return 200, job, {}

    def logs(self, query: Dict[str, str]) -> Tuple[int, Any, Dict[str, str]]:
        client = query.get("client")
        if client is not None and client != "" and not client.isdigit():
            return 400, error_body("bad_request", "A client id is a number, like 3"), {}
        after_text = query.get("after", "0")
        if not after_text.isdigit():
            return 400, error_body("bad_request", "after is a line's seq number"), {}
        limit_text = query.get("limit", "200")
        if not limit_text.isdigit() or not 1 <= int(limit_text) <= 1000:
            return 400, error_body("bad_request", "limit is 1 to 1000"), {}
        lines = [l for l in self.lines if client in (None, "") or l["client"] == int(client)]
        if query.get("q"):
            q = query["q"].lower()
            hits = [l for l in reversed(lines) if q in l["text"].lower()]
            if query.get("before", "").isdigit():
                hits = [l for l in hits if l["seq"] < int(query["before"])]
            return 200, {"lines": hits[:200], "more": None, "search": True}, {}
        after, limit = int(after_text), int(limit_text)
        later = [l for l in lines if l["seq"] > after]
        page = later[:limit]
        nxt = max((l["seq"] for l in page), default=after)
        return 200, {"lines": page, "next": nxt, "more": len(later) > limit}, {}

    def webhook_route(self, method: str, p: str, data: Dict[str, Any]) -> Tuple[int, Any, Dict[str, str]]:
        if (method, p) == ("GET", "/webhooks"):
            return 200, {"webhooks": [{k: v for k, v in h.items() if k != "secret"} for h in self.webhooks], "max": 5}, {}
        if (method, p) == ("POST", "/webhooks"):
            url = data.get("url")
            if not isinstance(url, str):
                return 400, error_body("bad_request", 'Send the address as "url"'), {}
            if len(self.webhooks) >= 5:
                return 409, error_body("limit_reached", "You have 5 webhooks already; delete one first"), {}
            secret = data.get("secret")
            generated = not isinstance(secret, str)
            hook = {"id": "wh_" + os.urandom(6).hex()[:11], "url": url, "events": data.get("events") or ["client", "job"], "clients": data.get("clients") or [],
                    "created": now_ms(), "failures": 0, "disabled": False, "last_delivery": None, "secret": "whsec_" + "0" * 48 if generated else secret}
            self.webhooks.append(hook)
            out = {k: v for k, v in hook.items() if k != "secret"}
            if generated:
                out["secret"] = hook["secret"]
            return 201, {"webhook": out}, {}
        m = re.fullmatch(r"/webhooks/([^/]+)(/test)?", p)
        if m:
            hook = next((h for h in self.webhooks if h["id"] == m.group(1)), None)
            if hook is None:
                return 404, error_body("webhook_not_found", "No such webhook"), {}
            if method == "DELETE" and not m.group(2):
                self.webhooks.remove(hook)
                return 204, b"", {}
            if method == "POST" and m.group(2):
                hook["last_delivery"] = {"at": now_ms(), "ok": True, "status": 200, "error": None}
                return 200, {"delivered": True, "status": 200, "error": None, "delivery": "dl_" + "1" * 16}, {}
        return 404, error_body("not_found", "There's no such API endpoint. See https://docs.rove.wtf/rove-api"), {}

    def mcp(self, headers: Dict[str, str], body: bytes) -> Tuple[int, Any, Dict[str, str]]:
        key, refusal = self.auth(headers, {})
        if refusal:
            return refusal
        msg = json.loads(body.decode())
        self.mcp_calls.append(msg)
        method = msg.get("method")
        if method == "initialize":
            return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"protocolVersion": msg["params"]["protocolVersion"], "serverInfo": {"name": "rove", "version": "1"}, "capabilities": {"tools": {}}}}, {}
        if method == "tools/list":
            return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"tools": [{"name": "rove_status", "title": "Status", "description": "Status", "inputSchema": {"type": "object"}}, {"name": "join_game", "title": "Join game", "description": "Join", "inputSchema": {"type": "object"}}]}}, {}
        if method == "tools/call":
            name = msg["params"]["name"]
            args = msg["params"].get("arguments") or {}
            if name == "join_game":
                if args.get("private_link") == "slow":
                    return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"content": [{"type": "text", "text": "Too many launches; wait a little"}], "structuredContent": {"error": "Too many launches; wait a little", "code": "rate_limited", "retry_after": 4}, "isError": True}}, {}
                if args.get("private_link") == "bad":
                    return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"content": [{"type": "text", "text": "That private server link doesn't work"}], "structuredContent": {"error": "That private server link doesn't work"}, "isError": True}}, {}
                made = [self.new_client(sandbox=False, place=args.get("place_id")) for _ in (args.get("account_ids") or ["first"])]
                ids = ", ".join(str(c["id"]) for c in made)
                text = f"Launching {len(made)} client{'s' if len(made) > 1 else ''}. Client id{'s' if len(made) > 1 else ''} {ids}. Joining takes 10-60 seconds: call wait_for_client."
                return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"content": [{"type": "text", "text": text}], "structuredContent": {"message": text}, "isError": False}}, {}
            if name == "rove_status":
                return 200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"content": [{"type": "text", "text": "{}"}], "structuredContent": {"session": {"active": True}}, "isError": False}}, {}
            return 200, {"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32602, "message": f"Unknown tool {name}"}}, {}
        return 200, {"jsonrpc": "2.0", "id": msg.get("id"), "error": {"code": -32601, "message": "Method not found"}}, {}

    # ---------- the event stream ----------

    def events_handshake(self, handler: "Handler", query: Dict[str, str]) -> None:
        headers = {k.lower(): v for k, v in handler.headers.items()}
        refusal = None
        key, auth_refusal = self.auth(headers, query, events=True)
        if self.ws_refusals:
            refusal = self.ws_refusals.pop(0)
        elif auth_refusal:
            refusal = auth_refusal
        elif "read" not in key["scopes"]:
            refusal = (403, error_body("missing_scope", 'The event stream needs a key with the "read" scope'), {})
        elif headers.get("upgrade", "").lower() != "websocket":
            refusal = (400, error_body("bad_request", "Connect with a WebSocket (wss://.../api/v1/events)"), {})
        elif any(k not in ("client", "output", "job", "batch") for k in (query.get("kinds") or "").split(",") if k):
            bad = next(k for k in query["kinds"].split(",") if k not in ("client", "output", "job", "batch"))
            refusal = (400, error_body("bad_request", f"There is no event kind {bad}; kinds are client, output, job, batch"), {})
        elif self.session != "active":
            refusal = (409, error_body("not_linked", "Your Discord account isn't linked to a Rove session."), {})
        elif len(self.sockets) >= self.socket_limit:
            refusal = (429, error_body("rate_limited", "At most 3 event sockets at once", 30), {"Retry-After": "30"})
        if refusal:
            status, body, extra = refusal
            handler.send_answer(status, body, extra)
            return
        accept = base64.b64encode(hashlib.sha1((headers["sec-websocket-key"] + GUID).encode()).digest()).decode()
        head = ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: upgrade\r\n"
                f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode()
        kinds = [k for k in (query.get("kinds") or "").split(",") if k] or ["client", "output", "job", "batch"]
        clients = [int(c) for c in query["clients"].split(",")] if query.get("clients") else None
        hello = ws_frame(0x1, json.dumps({"type": "hello", "key": dict(key, hint=f"rove_{key['id']}_…"), "kinds": kinds, "clients": clients, "at": now_ms()}).encode())
        session = ws_frame(0x1, json.dumps({"type": "session", "state": "active", "at": now_ms()}).encode())
        first = head + hello + session
        if "client" in kinds:
            shown = [self.clients[i] for i in sorted(self.clients) if clients is None or i in clients]
            first += ws_frame(0x1, json.dumps({"type": "clients", "clients": shown, "at": now_ms()}).encode())
        sock = Socket(self, handler.connection, query)
        with self.lock:
            self.sockets.append(sock)
            self.connections += 1
        handler.wfile.write(first)  # right after the 101: the SDK must keep these bytes
        handler.wfile.flush()
        sock.run()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    mock: MockRove

    def log_message(self, *args: Any) -> None:  # quiet
        pass

    def send_answer(self, status: int, body: Any, headers: Optional[Dict[str, str]] = None) -> None:
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        if not isinstance(body, bytes):
            self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        if status == 429 and "Retry-After" not in (headers or {}) and isinstance(body, dict):
            ra = body.get("error", {}).get("retry_after")
            if ra is not None:
                self.send_header("Retry-After", str(ra))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def _serve(self) -> None:
        mock = self.mock
        parts = urlsplit(self.path)
        query = {k: v[0] for k, v in parse_qs(parts.query, keep_blank_values=True).items()}
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        headers = {k.lower(): v for k, v in self.headers.items()}
        record = {"method": self.command, "path": parts.path, "query": query, "headers": headers, "body": body, "conn": self.client_address[1]}
        with mock.lock:
            mock.requests.append(record)
        fault = mock.take_fault(self.command, parts.path)
        if fault is not None:
            if fault.delay:
                time.sleep(fault.delay)
            if fault.drop:
                if fault.after:
                    with mock.lock:
                        mock.handle(self.command, parts.path, query, headers, body)
                self.close_connection = True
                try:
                    self.connection.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                return
            if fault.raw is not None:
                self.wfile.write(fault.raw)
                self.close_connection = True
                return
            if fault.status:
                self.send_answer(fault.status, fault.body if fault.body is not None else b"", fault.headers)
                return
        if parts.path == "/api/v1/events" and self.command == "GET":
            mock.events_handshake(self, query)
            self.close_connection = True
            return
        if parts.path == "/mcp":
            status, answer, extra = mock.mcp(headers, body)
        else:
            with mock.lock:
                status, answer, extra = mock.handle(self.command, parts.path, query, headers, body)
        self.send_answer(status, answer, dict(extra, **{"Cache-Control": "no-store"}))

    do_GET = do_POST = do_DELETE = do_HEAD = do_PUT = _serve


class QuietServer(ThreadingHTTPServer):
    def handle_error(self, request: Any, client_address: Any) -> None:  # connection resets in tests are expected
        pass


class Running:
    """A started mock: ``url`` (``http://127.0.0.1:<port>/api/v1``) and ``state`` (the MockRove)."""

    def __init__(self) -> None:
        self.state = MockRove()
        handler = type("BoundHandler", (Handler,), {"mock": self.state})
        self.httpd = QuietServer(("127.0.0.1", 0), handler)
        self.httpd.daemon_threads = True
        self.state.server = self.httpd
        self.port = self.httpd.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}/api/v1"
        self.thread = threading.Thread(target=self.httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self.thread.start()

    def stop(self) -> None:
        for s in list(self.state.sockets):
            s.closed.set()
        self.httpd.shutdown()
        self.httpd.server_close()
