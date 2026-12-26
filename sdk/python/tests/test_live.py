"""Live tests against a real Rove API (sandbox clients only: no Roblox account needed).

Skipped unless ROVE_TEST_URL and ROVE_TEST_KEY are set. Optional:
ROVE_TEST_READONLY_KEY (a key with only "read", for the 403 checks). The
webhook checks point at a local http://127.0.0.1 receiver, which only a
private test server accepts (Rove's public server takes public https
addresses only, so they are skipped there). Every client and webhook made
here is removed again.
"""

import asyncio
import json
import os
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from rove import (
    AsyncRove,
    AuthenticationError,
    BadRequestError,
    ClientEndedError,
    ConflictError,
    InputError,
    JobError,
    JobTimeoutError,
    NotFoundError,
    PermissionDeniedError,
    RejectedError,
    Rove,
    verify_webhook,
)

URL = os.environ.get("ROVE_TEST_URL")
KEY = os.environ.get("ROVE_TEST_KEY")
READONLY = os.environ.get("ROVE_TEST_READONLY_KEY")
pytestmark = pytest.mark.skipif(not (URL and KEY), reason="set ROVE_TEST_URL and ROVE_TEST_KEY to run the live tests")


@pytest.fixture(scope="module")
def rove():
    client = Rove(KEY, base_url=URL, timeout=30)
    yield client
    client.close()


@pytest.fixture(scope="module")
def sandbox(rove):
    rove.clients.remove_ended()
    launched = rove.clients.launch(sandbox=True, wait=True, wait_timeout=120)
    assert len(launched.clients) == 1 and launched.clients[0].ready, launched
    handle = rove.client(launched.clients[0])
    yield handle
    try:
        rove.clients.stop(handle.id)
        rove.clients.wait(handle.id, ("ended", "failed"), timeout=30)
        rove.clients.remove(handle.id)
    except Exception:
        pass


class Receiver:
    """A local webhook receiver that keeps the raw bodies and headers."""

    def __init__(self):
        got = self.got = []

        class H(BaseHTTPRequestHandler):
            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                got.append({"path": self.path, "headers": {k.lower(): v for k, v in self.headers.items()}, "body": raw})
                self.send_response(200)
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"ok")

            def log_message(self, *a):
                pass

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def url(self, path):
        return f"http://127.0.0.1:{self.port}{path}"

    def wait(self, pred, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            hits = [d for d in self.got if pred(d)]
            if hits:
                return hits
            time.sleep(0.1)
        return []

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def test_index_and_status(rove):
    assert rove.index().version == 1
    status = rove.status()
    assert status.session.linked and status.session.active
    assert set(status.key.scopes) >= {"read", "control", "execute"}
    assert status.session.max_clients and status.server.max_clients


def test_accounts_list(rove):
    accounts = rove.accounts.list()
    assert isinstance(accounts, list)
    for a in accounts:
        assert set(a.raw) == {"alias", "display_name", "favorite", "group", "id", "label", "status", "user_id", "user_name"}


def test_execute_values_errors_and_jobs(rove, sandbox):
    job = rove.execute('print("hello from the sdk")\nwarn("careful")\nreturn 6 * 7, "two words %", nil, true, Vector3.new(1, 2, 3)', [sandbox.id])
    run = job.run_for(sandbox.id)
    assert job.done and run.ok, run
    assert [(v.type, v.value) for v in run.values] == [("number", "42"), ("string", "two words %"), ("nil", "nil"), ("boolean", "true"), ("Vector3", "1, 2, 3")]
    assert run.python_values[:4] == [42, "two words %", None, True]
    assert [(l.level, l.text) for l in run.output] == [("print", "hello from the sdk"), ("warn", "careful")]
    assert rove.jobs.get(job.id).done
    bad = sandbox.execute("local t = nil\nreturn t.x")
    assert bad.status == "error" and "script:2" in bad.error
    compile_error = sandbox.execute("return (")
    assert compile_error.status == "error" and "script:1" in compile_error.error
    with pytest.raises(JobError) as info:
        rove.execute("error('boom', 0)", sandbox.id, raise_on_error=True)
    assert info.value.failures[0].error == "boom"
    late = rove.execute('task.wait(1.5)\nprint("late line")\nreturn "late"', [sandbox.id], wait=False)
    assert late.state == "running"
    done = rove.jobs.wait(late, timeout=30)
    assert done.run_for(sandbox.id).value == "late" and done.run_for(sandbox.id).output[-1].text == "late line"
    with pytest.raises(JobTimeoutError) as info:
        rove.execute("task.wait(3)\nreturn 1", [sandbox.id], timeout=0.5)
    assert rove.jobs.wait(info.value.job, timeout=30).run_for(sandbox.id).value == 1
    assert sandbox.eval("return ROVE_SLOT, #ROVE_TEAM") == 0
    many = rove.execute("return " + ", ".join(str(i) for i in range(25)), sandbox.id)
    assert len(many.clients[0].values) == 20


def test_logs(rove, sandbox):
    sandbox.execute('for i = 1, 5 do print("paged line " .. i) end')
    page = rove.logs.list(sandbox.id, limit=2)
    assert len(page.lines) <= 2 and page.more is True and isinstance(page.next, int)
    lines = list(rove.logs.iter(sandbox.id, page_size=3))
    texts = [l.text for l in lines]
    assert [t for t in texts if t.startswith("paged line")] == [f"paged line {i}" for i in range(1, 6)]
    assert len({l.seq for l in lines}) == len(lines)
    assert [l.text for l in rove.logs.tail(sandbox.id, 50) if l.text.startswith("paged line")][-1] == "paged line 5"
    found = rove.logs.search("paged line 3", sandbox.id)
    assert found.search and found.more is None and any(l.text == "paged line 3" for l in found.lines)
    assert any(l.text == "paged line 1" for l in rove.logs.search_iter("paged line", sandbox.id, max_pages=3))

    def later():
        time.sleep(1.0)
        sandbox.execute('print("followed line")')

    threading.Thread(target=later).start()
    seen = []
    for line in rove.logs.follow(sandbox.id, poll_interval=0.5, timeout=20):
        seen.append(line.text)
        if line.text == "followed line":
            break
    assert "followed line" in seen
    from rove._base import Op

    with pytest.raises(BadRequestError, match="limit is 1 to 1000"):
        rove._transport.call(Op("GET", "/logs", query={"limit": 0}, parse=lambda r: r))


def test_event_stream_sync(rove, sandbox):
    with rove.events() as stream:
        hello = stream.wait(lambda e: e.type == "hello", timeout=10)
        assert hello is not None and set(hello.kinds) == {"client", "output", "job", "batch"}
        snapshot = stream.wait(lambda e: e.type == "clients", timeout=10)
        assert sandbox.id in [c.id for c in snapshot.clients]
        stream.ping()
        assert stream.wait(lambda e: e.type == "pong", timeout=10) is not None
        job = rove.execute('print("event stream line")\nreturn 1', [sandbox.id])
        got = stream.wait(lambda e: e.type == "job" and e.job.id == job.id, timeout=15)
        assert got is not None and got.job.run_for(sandbox.id).value == 1
        out = stream.wait(lambda e: e.type == "output" and any(l.text == "event stream line" for l in e.lines), timeout=15)
        assert out is not None and out.client == sandbox.id
    assert stream.finished


def test_event_stream_filters_and_close(rove, sandbox):
    stream = rove.events(kinds=["job"], clients=[sandbox.id])
    hello = stream.wait(lambda e: e.type == "hello", timeout=10)
    assert hello.kinds == ["job"] and hello.clients == [sandbox.id]
    sandbox.execute('print("not for this socket")')
    job_event = stream.wait(lambda e: e.type in ("job", "output", "clients"), timeout=10)
    assert job_event is not None and job_event.type == "job"
    stream.close()
    assert stream.next_event(timeout=1) is None or stream.finished


def test_event_stream_async(sandbox):
    async def main():
        async with AsyncRove(KEY, base_url=URL) as arove:
            status = await arove.status()
            assert status.session.active
            async with arove.events(kinds=["job", "output"]) as stream:
                await stream.wait(lambda e: e.type == "hello", timeout=10)
                job = await arove.execute('print("async line")\nreturn "async"', [sandbox.id])
                assert job.run_for(sandbox.id).value == "async"
                got = await stream.wait(lambda e: e.type == "job" and e.job.id == job.id, timeout=15)
                assert got is not None
            page = await arove.logs.list(sandbox.id, limit=5)
            assert page.lines
            h = arove.client(sandbox.id)
            assert (await h.get()).ready
            assert (await h.press_key("W")).keys == ["W"]

    asyncio.run(main())


def test_input_helpers_in_a_sandbox(rove, sandbox):
    """Every helper script compiles and runs in the real engine; key and GUI input work in a sandbox."""
    assert sandbox.press_key("w").keys == ["W"]
    held = sandbox.hold_key(["W", "shift"])
    assert set(held.held) >= {"W", "LeftShift"}
    assert sandbox.eval("return game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W)") is True
    assert "W" not in sandbox.release_key("W").held
    assert sandbox.release_all().held == []
    state = sandbox.character()
    assert state.health > 0
    assert sandbox.turn(90).direction != state.look
    # A local button: click it by path and by its screen position.
    sandbox.execute('''
local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
local old = pg:FindFirstChild("SdkLiveTest") if old then old:Destroy() end
local sg = Instance.new("ScreenGui") sg.Name = "SdkLiveTest"
local b = Instance.new("TextButton") b.Name = "Go" b.Size = UDim2.fromOffset(200, 100) b.Position = UDim2.fromOffset(300, 300) b.Parent = sg
sg.Parent = pg
getgenv().SDK_CLICKS = 0
b.Activated:Connect(function() getgenv().SDK_CLICKS += 1 end)
''', raise_on_error=True)
    click = sandbox.click_gui("SdkLiveTest.Go")
    assert click.target and click.target.endswith("SdkLiveTest.Go") and "Activated" in click.fired, click
    assert sandbox.eval("return getgenv().SDK_CLICKS") == 1
    at = sandbox.click(click.x, click.y)
    assert at.target and at.target.endswith("SdkLiveTest.Go"), at
    assert sandbox.tap(click.x, click.y).target
    assert sandbox.eval("return getgenv().SDK_CLICKS") == 3
    miss = sandbox.click(5, 1070)
    assert miss.target is None or not miss.target.endswith("SdkLiveTest.Go")
    with pytest.raises(InputError, match="no GUI object"):
        sandbox.click_gui("SdkLiveTest.Nope")
    with pytest.raises(InputError, match="no KeyCode"):
        sandbox.press_key("NotAKey")
    sandbox.execute('game:GetService("Players").LocalPlayer.PlayerGui.SdkLiveTest:Destroy()')


def test_webhooks_live(rove, sandbox):
    rx = Receiver()
    made = []
    try:
        try:
            hook = rove.webhooks.create(rx.url("/all"))
        except BadRequestError as exc:
            pytest.skip(f"this server takes no local webhooks ({exc.message})")
        made.append(hook)
        assert hook.secret and hook.secret.startswith("whsec_")
        own = rove.webhooks.create(rx.url("/jobs"), events=["job"], secret="sdk-live-secret-0123456789")
        made.append(own)
        assert own.secret is None
        listed = rove.webhooks.list()
        assert {h.id for h in listed} >= {hook.id, own.id} and all(h.secret is None for h in listed)
        test = rove.webhooks.test(hook.id)
        assert test.delivered and test.status == 200
        ping = rx.wait(lambda d: d["headers"].get("x-rove-event") == "ping")[0]
        delivery = verify_webhook(ping["body"], ping["headers"], hook.secret)
        assert delivery.type == "ping" and delivery.webhook == hook.id and delivery.id == ping["headers"]["x-rove-delivery"]
        job = rove.execute("return 'for the hooks'", [sandbox.id])
        jobs = rx.wait(lambda d: d["headers"].get("x-rove-event") == "job" and d["path"] == "/jobs")
        assert jobs, rx.got
        d = verify_webhook(jobs[0]["body"], jobs[0]["headers"], "sdk-live-secret-0123456789")
        assert d.job.id == job.id
        assert rx.wait(lambda d: d["headers"].get("x-rove-event") == "job" and d["path"] == "/all")
    finally:
        for h in made:
            rove.webhooks.remove(h.id)
        rx.close()
    with pytest.raises(NotFoundError):
        rove.webhooks.remove(made[0].id)


def test_client_errors_and_lifecycle(rove):
    launched = rove.clients.launch(sandbox=True, wait=True)
    cid = launched.clients[0].id
    with pytest.raises(RejectedError):
        rove.clients.rejoin(cid)
    with pytest.raises(ConflictError) as info:
        rove.clients.remove(cid)
    assert info.value.code == "client_running"
    assert rove.clients.stop(cid) == [cid]
    with pytest.raises(ClientEndedError):
        rove.clients.wait_ready(cid, timeout=30)
    ended = rove.clients.wait(cid, ("ended", "failed"), timeout=30)
    assert ended.state == "ended"
    rove.clients.remove(cid)
    with pytest.raises(NotFoundError):
        rove.clients.get(cid)
    with pytest.raises(RejectedError):
        rove.clients.launch(sandbox=8)


def test_wrong_key_is_401(rove):
    # its own forwarded address, so the failure doesn't count against 127.0.0.1
    bad = Rove("rove_000000000000_" + "A" * 43, base_url=URL, headers={"X-Forwarded-For": "10.77.0.9"}, max_retries=0)
    with pytest.raises(AuthenticationError):
        bad.status()
    bad.close()


@pytest.mark.skipif(not READONLY, reason="set ROVE_TEST_READONLY_KEY for the scope checks")
def test_read_only_key():
    ro = Rove(READONLY, base_url=URL)
    with pytest.raises(PermissionDeniedError) as info:
        ro.execute("return 1")
    assert info.value.scope == "execute"
    with pytest.raises(PermissionDeniedError):
        ro.accounts.list()
    assert ro.status().key.scopes == ["read"]
    with ro.events() as stream:
        assert stream.wait(lambda e: e.type == "hello", timeout=10) is not None
    ro.close()


def test_mcp_live(rove):
    tools = rove.mcp.list_tools()
    assert len(tools) >= 70 and any(t.name == "join_game" for t in tools)
    status = rove.mcp.call_tool("rove_status")
    assert not status.is_error and status.data["session"]["active"] is True


def test_private_link_launch_reaches_rove(rove):
    """The REST launch can't carry a private-server link; the SDK sends it through MCP's join_game."""
    if rove.accounts.list():
        pytest.skip("this session has accounts: a private-link launch would really start a client")
    with pytest.raises(RejectedError) as info:
        rove.clients.launch(1818, private_link="https://www.roblox.com/share?code=00000000000000000000000000000000&type=Server")
    assert info.value.message


def test_cli_live():
    env = dict(os.environ, ROVE_API_KEY=KEY, ROVE_API_URL=URL)
    out = subprocess.run([sys.executable, "-m", "rove", "--json", "status"], capture_output=True, text=True, env=env, timeout=60)
    assert out.returncode == 0, out.stderr
    assert json.loads(out.stdout)["session"]["active"] is True and KEY not in out.stdout
    out = subprocess.run([sys.executable, "-m", "rove", "clients"], capture_output=True, text=True, env=env, timeout=60)
    assert out.returncode == 0
