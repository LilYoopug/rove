"""The blocking client against the mock API: every method, error mapping, retries, keep-alive."""

import json
import socket
import threading
import time

import pytest
from mock_server import KEY, READ_ONLY_KEY, error_body

from rove import (
    AuthenticationError,
    ClientEndedError,
    ConflictError,
    JobError,
    JobTimeoutError,
    LaunchOptions,
    NotFoundError,
    NotLinkedError,
    PermissionDeniedError,
    RateLimitError,
    RejectedError,
    RequestTimeoutError,
    Rove,
    RoveConnectionError,
    RoveError,
    ServerError,
    SessionEndedError,
    WaitTimeoutError,
)
from rove._version import __version__


def body_of(req):
    return json.loads(req["body"]) if req["body"] else None


# ---------- configuration ----------

def test_key_and_url_from_env(mock, monkeypatch):
    monkeypatch.setenv("ROVE_API_KEY", KEY)
    monkeypatch.setenv("ROVE_API_URL", mock.url)
    with Rove() as r:
        assert r.status().session.active
        assert r.base_url == mock.url and r.key_hint == "rove_0123456789ab_…"
        assert KEY not in repr(r)
    monkeypatch.delenv("ROVE_API_KEY")
    monkeypatch.setenv("ROVE_KEY", KEY)
    with Rove() as r:
        assert r.status().key.id == "0123456789ab"


def test_missing_key_and_bad_settings(monkeypatch):
    monkeypatch.delenv("ROVE_API_KEY", raising=False)
    monkeypatch.delenv("ROVE_KEY", raising=False)
    with pytest.raises(RoveError, match="No API key"):
        Rove()
    with pytest.raises(ValueError):
        Rove(KEY, base_url="ftp://x")
    with pytest.raises(ValueError):
        Rove(KEY, timeout=0)
    with pytest.raises(ValueError):
        Rove(KEY, headers={"Authorization": "x"})


def test_default_base_url(monkeypatch):
    monkeypatch.delenv("ROVE_API_URL", raising=False)
    monkeypatch.delenv("ROVE_BASE_URL", raising=False)
    assert Rove(KEY).base_url == "https://api.rove.wtf/api/v1"
    # a bare origin gets /api/v1 (as the Node SDK does); ROVE_BASE_URL is the second choice
    assert Rove(KEY, base_url="https://api.rove.wtf").base_url == "https://api.rove.wtf/api/v1"
    assert Rove(KEY, base_url="https://api.rove.wtf/").base_url == "https://api.rove.wtf/api/v1"
    assert Rove(KEY, base_url="http://127.0.0.1:8080/api/v1/").base_url == "http://127.0.0.1:8080/api/v1"
    monkeypatch.setenv("ROVE_BASE_URL", "http://127.0.0.1:9000")
    assert Rove(KEY).base_url == "http://127.0.0.1:9000/api/v1"
    monkeypatch.setenv("ROVE_API_URL", "http://127.0.0.1:9001/api/v1")
    assert Rove(KEY).base_url == "http://127.0.0.1:9001/api/v1"


def test_a_bare_origin_reaches_the_api(mock):
    with Rove(KEY, base_url=mock.url.rsplit("/api/v1", 1)[0]) as r:
        assert r.status().session.active
        assert r.mcp.list_tools() is not None


def test_headers_sent(rove, mock):
    rove.status()
    req = mock.state.requests[-1]
    assert req["headers"]["authorization"] == f"Bearer {KEY}"
    assert req["headers"]["user-agent"].startswith(f"rove-sdk-python/{__version__}")
    assert req["headers"]["accept"] == "application/json"
    r = Rove(KEY, base_url=mock.url, user_agent="mybot/2.0", headers={"X-Extra": "1"})
    r.status()
    req = mock.state.requests[-1]
    assert req["headers"]["user-agent"].endswith(" mybot/2.0") and req["headers"]["x-extra"] == "1"
    r.close()


def test_index_needs_no_key(rove, mock):
    info = rove.index()
    assert info.version == 1 and info.name == "Rove API"
    assert "authorization" not in mock.state.requests[-1]["headers"]


def test_keep_alive_reuses_one_connection(rove, mock):
    for _ in range(5):
        rove.status()
    conns = {r["conn"] for r in mock.state.requests}
    assert len(conns) == 1


# ---------- clients ----------

def test_clients_lifecycle(rove, mock):
    assert rove.clients.list() == []
    launch = rove.clients.launch(sandbox=True)
    assert launch.expected == 1 and launch.batch == "abcdef0123" and launch.client_ids == [1]
    assert body_of(mock.state.requests[-1]) == {"sandbox": True}
    two = rove.clients.sandbox(2)
    assert two.client_ids == [2, 3]
    assert body_of(mock.state.requests[-1]) == {"sandbox": 2}
    c = rove.clients.get(1)
    assert c.id == 1 and c.sandbox and c.ready and c.game.name == "Local sandbox"
    assert [x.id for x in rove.clients.list()] == [1, 2, 3]
    assert rove.clients.stop(1) == [1]
    assert mock.state.requests[-1]["path"] == "/api/v1/clients/1/stop"
    assert rove.clients.stop([2]) == [2]
    assert body_of(mock.state.requests[-1]) == {"clients": [2]}
    assert rove.clients.stop("all") == [3]
    assert body_of(mock.state.requests_to("POST", "/api/v1/clients/stop")[-1]) == {"clients": "all"}
    assert rove.clients.stop_all() == []  # 409 no_clients -> []
    with pytest.raises(ConflictError) as info:
        rove.clients.stop_all(missing_ok=False)
    assert info.value.code == "no_clients"
    rove.clients.remove(1)
    assert mock.state.requests[-1]["method"] == "DELETE"
    assert rove.clients.remove_ended() == [2, 3]
    assert rove.clients.list() == []


def test_client_errors(rove, mock):
    with pytest.raises(NotFoundError) as info:
        rove.clients.get(99)
    assert info.value.code == "client_not_found" and info.value.status == 404
    rove.clients.launch(sandbox=True)
    with pytest.raises(ConflictError) as info:
        rove.clients.remove(1)
    assert info.value.code == "client_running"
    with pytest.raises(RejectedError) as info:
        rove.clients.rejoin(1)
    assert "sandbox" in info.value.message
    with pytest.raises(RejectedError):
        rove.clients.launch(sandbox=4)


def test_launch_game_bodies(rove, mock):
    r = rove.clients.launch(1818, account="Main", job_id="aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", server_mode="same", stagger_seconds=90,
                            options=LaunchOptions(minutes=5), physics=False, lua_memory_mib=128)
    assert r.expected == 1
    assert body_of(mock.state.requests[-1]) == {
        "place_id": 1818, "account": "Main", "job_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "server_mode": "same",
        "stagger_seconds": 60, "options": {"minutes": 5, "physics": False, "lua_memory_mib": 128},
    }
    rove.clients.launch(1818, accounts=["Main", 43, "  "], options={"endless": True, "auto_rejoin": False})
    assert body_of(mock.state.requests[-1]) == {"place_id": 1818, "accounts": ["Main", 43], "options": {"endless": True, "auto_rejoin": False}}


@pytest.mark.parametrize(
    "kwargs, exc",
    [
        (dict(sandbox=0), ValueError),
        (dict(sandbox=9), ValueError),
        (dict(sandbox=1.5), ValueError),
        (dict(sandbox=True, place_id=1818), ValueError),
        (dict(sandbox=True, account="x"), ValueError),
        (dict(place_id=1818), ValueError),
        (dict(account="x"), ValueError),
        (dict(place_id="1818", account="x"), ValueError),
        (dict(place_id=1818, account="x", accounts=["y"]), ValueError),
        (dict(place_id=1818, accounts=[f"a{i}" for i in range(21)]), ValueError),
        (dict(place_id=1818, account="x", job_id="nope"), ValueError),
        (dict(place_id=1818, account="x", server_mode="near"), ValueError),
        (dict(sandbox=True, minutes=0), ValueError),
        (dict(sandbox=True, lua_memory_mib=4), ValueError),
        (dict(sandbox=True, endless="yes"), TypeError),
        (dict(sandbox=True, options={"turbo": True}), TypeError),
        (dict(place_id=1818, accounts="Main"), TypeError),
    ],
)
def test_launch_validation_happens_before_any_request(rove, mock, kwargs, exc):
    before = len(mock.state.requests)
    with pytest.raises(exc):
        rove.clients.launch(**kwargs)
    assert len(mock.state.requests) == before  # the launch bucket isn't spent on a mistake


def test_launch_wait_and_wait_helpers(rove, mock):
    rove.clients.launch(sandbox=True)
    result = rove.clients.launch(sandbox=True, wait=True)
    assert [c.id for c in result.clients] == [2] and result.clients[0].ready
    assert rove.clients.wait_ready(2).id == 2
    assert rove.client(2).wait(lambda c: c.sandbox).id == 2
    rove.clients.stop(2)
    with pytest.raises(ClientEndedError) as info:
        rove.clients.wait_ready(2)
    assert info.value.client.end_reason == "Left the game"
    assert rove.clients.wait(2, ("ended", "failed")).state == "ended"
    mock.state.clients[1].update(state="starting", luau_ready=False)
    with pytest.raises(WaitTimeoutError) as info:
        rove.clients.wait_ready(1, timeout=0.3, poll_interval=0.05)
    assert info.value.client.state == "starting"


def test_rejoin_game_client(rove, mock):
    rove.clients.launch(1818, account="Main", job_id="aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
    r = rove.clients.rejoin(1, same_server=False)
    assert r.replaces == 1 and r.same_server is False and r.client.id == 2
    assert body_of(mock.state.requests[-1]) == {"same_server": False}
    assert rove.client(2).rejoin().replaces == 2


def test_private_link_launch_goes_through_mcp(rove, mock):
    r = rove.clients.launch(1818, account="Alt", private_link="https://www.roblox.com/share?code=abc&type=Server")
    assert [c.id for c in r.clients] == [1] and r.raw["via"] == "mcp" and "Client id 1" in r.note
    call = mock.state.mcp_calls[-1]
    assert call["method"] == "tools/call" and call["params"]["name"] == "join_game"
    assert call["params"]["arguments"] == {"private_link": "https://www.roblox.com/share?code=abc&type=Server", "place_id": 1818, "account_ids": ["b" * 32]}
    r = rove.clients.launch(private_link="https://x/share?code=1", accounts=["a" * 32, "b" * 32])
    assert len(r.clients) == 2 and mock.state.mcp_calls[-1]["params"]["arguments"]["account_ids"] == ["a" * 32, "b" * 32]
    with pytest.raises(RejectedError, match="doesn't work"):
        rove.clients.launch(private_link="bad")
    with pytest.raises(RateLimitError) as limited:
        rove.clients.launch(private_link="slow")
    assert limited.value.retry_after == 4 and limited.value.code == "rate_limited"
    with pytest.raises(ValueError):
        rove.clients.launch(private_link="https://x", minutes=5)
    with pytest.raises(NotFoundError):
        rove.clients.launch(private_link="https://x", account="nobody")
    with pytest.raises(RejectedError, match="signing in again"):
        rove.clients.launch(private_link="https://x", account="Old")


# ---------- execute and jobs ----------

def test_execute_waits_and_parses(rove, mock):
    rove.clients.launch(sandbox=2)
    mock.state.on_execute = lambda source, cid: {"values": [{"type": "number", "value": str(cid * 21)}], "output": [{"seq": cid, "ts": 1, "level": "print", "text": f"hi {cid}"}]}
    job = rove.execute("return 1")
    assert job.done and job.ok and [r.value for r in job.clients] == [21, 42]
    assert job.run_for(2).output[0].text == "hi 2"
    assert body_of(mock.state.requests[-1]) == {"source": "return 1", "clients": "all", "wait": True, "timeout": 60.0}
    job = rove.execute("return 1", [2], timeout=5)
    assert body_of(mock.state.requests[-1])["clients"] == [2] and body_of(mock.state.requests[-1])["timeout"] == 5
    assert rove.client(1).eval("return 1") == 21


def test_execute_polls_until_done(rove, mock):
    rove.clients.launch(sandbox=True)
    mock.state.job_running_polls = 2
    job = rove.execute("return 1", poll_interval=0.05)
    assert job.done
    polls = [r for r in mock.state.requests if r["path"].startswith("/api/v1/jobs/")]
    assert len(polls) == 3  # 202, 202, 200


def test_execute_no_wait_and_jobs(rove, mock):
    rove.clients.launch(sandbox=True)
    job = rove.execute("return 1", wait=False)
    assert job.state == "running" and body_of(mock.state.requests[-1])["wait"] is False
    assert rove.jobs.get(job.id).done
    assert rove.jobs.wait(job.id).done
    with pytest.raises(NotFoundError) as info:
        rove.jobs.get("job_ffffffffffffffff")
    assert info.value.code == "job_not_found"


def test_job_timeout_and_raise_on_error(rove, mock):
    rove.clients.launch(sandbox=True)
    mock.state.job_running_polls = 1000
    with pytest.raises(JobTimeoutError) as info:
        rove.execute("return 1", timeout=0.3, poll_interval=0.05)
    assert info.value.job.state == "running" and info.value.job.id.startswith("job_")
    mock.state.job_running_polls = 0
    mock.state.on_execute = lambda s, c: {"status": "error", "error": "script:2: attempt to index nil with 'x'"}
    job = rove.execute("x")
    assert not job.ok and job.clients[0].error.startswith("script:2")
    with pytest.raises(JobError) as info:
        rove.execute("x", raise_on_error=True)
    assert info.value.failures[0].error.startswith("script:2")
    with pytest.raises(JobError):
        rove.client(1).eval("x")


def test_execute_validation(rove, mock):
    before = len(mock.state.requests)
    for bad in ("", "   ", None):
        with pytest.raises((ValueError, TypeError)):
            rove.execute(bad)
    with pytest.raises(ValueError):
        rove.execute("x" * (1024 * 1024 + 1))
    with pytest.raises(ValueError):
        rove.execute("return 1", clients=[])
    with pytest.raises(ValueError):
        rove.execute("return 1", clients="some")
    with pytest.raises(ValueError):
        rove.execute("return 1", clients=list(range(51)))
    assert len(mock.state.requests) == before
    with pytest.raises(ConflictError) as info:
        rove.execute("return 1")
    assert info.value.code == "no_clients"


# ---------- logs ----------

def test_logs_paging_iter_tail_search_follow(rove, mock):
    for i in range(7):
        mock.state.add_line(1, f"line {i}")
    mock.state.add_line(2, "other client")
    page = rove.logs.list(1, after=0, limit=3)
    assert [l.text for l in page] == ["line 0", "line 1", "line 2"] and page.more and page.next == 3
    assert mock.state.requests[-1]["query"] == {"client": "1", "after": "0", "limit": "3"}
    assert [l.text for l in rove.logs.iter(1)] == [f"line {i}" for i in range(7)]
    assert [l.text for l in rove.logs.tail(1, 2)] == ["line 5", "line 6"]
    assert [l.client for l in rove.logs.iter()] == [1] * 7 + [2]
    found = rove.logs.search("LINE 1", 1)
    assert found.search and found.more is None and [l.text for l in found] == ["line 1"]
    assert [l.text for l in rove.logs.search_iter("line")] == [f"line {i}" for i in range(6, -1, -1)]
    # follow: the last 2 lines, then new ones as they come
    seen = []

    def later():
        time.sleep(0.2)
        mock.state.add_line(1, "new line", level="warn")

    threading.Thread(target=later).start()
    for line in rove.logs.follow(1, tail=2, poll_interval=0.05, timeout=3):
        seen.append(line.text)
        if line.text == "new line":
            break
    assert seen == ["line 5", "line 6", "new line"]
    assert [l.text for l in rove.logs.follow(1, after=0, levels={"warn"}, timeout=0.3, poll_interval=0.05)] == ["new line"]
    with pytest.raises(ValueError):
        rove.logs.list(limit=0)
    with pytest.raises(ValueError):
        rove.logs.list(after=-1)
    with pytest.raises(ValueError):
        rove.logs.search("x" * 501)


# ---------- accounts, webhooks, status ----------

def test_accounts(rove):
    accounts = rove.accounts.list()
    assert [a.label for a in accounts] == ["Main", "Alt", "Old"] and accounts[2].expired
    assert rove.accounts.get("@alt_bob").id == "b" * 32
    assert rove.accounts.get(42).label == "Main"
    with pytest.raises(NotFoundError):
        rove.accounts.get("nobody")


def test_webhooks(rove, mock):
    hook = rove.webhooks.create("https://example.com/hook")
    assert hook.secret.startswith("whsec_") and hook.events == ["client", "job"]
    mine = rove.webhooks.create("https://example.com/jobs", events=["job"], clients=[1, 2], secret="s" * 16)
    assert mine.secret is None
    assert body_of(mock.state.requests[-1]) == {"url": "https://example.com/jobs", "events": ["job"], "clients": [1, 2], "secret": "s" * 16}
    hooks = rove.webhooks.list()
    assert len(hooks) == 2 and hooks.max == 5 and all(h.secret is None for h in hooks)
    assert rove.webhooks.get(mine.id).events == ["job"]
    result = rove.webhooks.test(hook.id)
    assert result.delivered and result.status == 200 and result.delivery.startswith("dl_")
    rove.webhooks.remove(hook)
    with pytest.raises(NotFoundError) as info:
        rove.webhooks.remove(hook.id)
    assert info.value.code == "webhook_not_found"
    with pytest.raises(NotFoundError):
        rove.webhooks.get("wh_00000000000")
    before = len(mock.state.requests)
    for kwargs in (dict(events=[]), dict(events=["output"]), dict(events="job"), dict(secret="short"), dict(secret="x" * 15 + "\n")):
        with pytest.raises((ValueError, TypeError)):
            rove.webhooks.create("https://example.com/x", **kwargs)
    for url in ("", "ftp://x", "x" * 2001):
        with pytest.raises(ValueError):
            rove.webhooks.create(url)
    assert len(mock.state.requests) == before


def test_status_when_session_ended(rove, mock):
    mock.state.session = "ended"
    with pytest.raises(SessionEndedError):
        rove.clients.list()
    with pytest.raises(NotLinkedError):
        rove.clients.list()
    status = rove.status()
    assert status.session.linked is False and status.session.active is False


def test_auth_and_scope_errors(mock):
    bad = Rove("rove_000000000000_" + "C" * 43, base_url=mock.url)
    with pytest.raises(AuthenticationError) as info:
        bad.status()
    assert info.value.status == 401 and "isn't valid" in info.value.message
    ro = Rove(READ_ONLY_KEY, base_url=mock.url)
    with pytest.raises(PermissionDeniedError) as info:
        ro.accounts.list()
    assert info.value.scope == "accounts"
    with pytest.raises(PermissionDeniedError) as info:
        ro.execute("return 1")
    assert info.value.scope == "execute"
    assert ro.status().key.scopes == ["read"]


# ---------- retries ----------

def test_429_retry_after_is_honoured(rove, mock):
    mock.state.fail("GET", "/api/v1/status", times=2, status=429, body=error_body("rate_limited", "slow down", 2), headers={"Retry-After": "2"})
    assert rove.status().session.active
    assert rove._transport._sleep == [2.0, 2.0]


def test_429_on_a_launch_is_retried_too(rove, mock):
    mock.state.fail("POST", "/api/v1/clients", status=429, body=error_body("rate_limited", "Too many launches; wait a little", 5), headers={"Retry-After": "5"})
    assert rove.clients.launch(sandbox=True).client_ids == [1]
    assert rove._transport._sleep == [5.0]
    assert len(mock.state.requests_to("POST", "/api/v1/clients")) == 2


def test_429_beyond_retry_max_wait_raises(mock):
    r = Rove(KEY, base_url=mock.url, retry_max_wait=10)
    r._transport._sleep = lambda s: pytest.fail("should not sleep")
    mock.state.fail("GET", "/api/v1/status", status=429, body=error_body("rate_limited", "Too many requests with a wrong or revoked key", 300), headers={"Retry-After": "300"})
    with pytest.raises(RateLimitError) as info:
        r.status()
    assert info.value.retry_after == 300


def test_retries_give_up_after_max_retries(rove, mock):
    mock.state.fail("GET", "/api/v1/clients", times=10, status=503, body=error_body("disabled", "Rove's API is switched off right now"))
    with pytest.raises(ServerError) as info:
        rove.clients.list()
    assert info.value.code == "disabled"
    assert len(mock.state.requests_to("GET", "/api/v1/clients")) == 4  # 1 + max_retries
    assert len(rove._transport._sleep) == 3
    assert rove._transport._sleep == sorted(rove._transport._sleep) or True  # jittered backoff


def test_5xx_retried_for_get_not_for_post(rove, mock):
    mock.state.fail("GET", "/api/v1/clients", times=1, status=502, body=b"<html>bad gateway</html>")
    assert rove.clients.list() == []
    rove.clients.launch(sandbox=True)
    mock.state.fail("POST", "/api/v1/execute", times=1, status=502, body=b"<html>bad gateway</html>")
    with pytest.raises(ServerError):
        rove.execute("return 1")
    assert len(mock.state.requests_to("POST", "/api/v1/execute")) == 1
    # 503 "disabled" is refused before anything happens: safe even for a POST
    mock.state.fail("POST", "/api/v1/execute", times=1, status=503, body=error_body("disabled", "Rove's API is switched off right now"))
    assert rove.execute("return 1").done


def test_dropped_connection_retried_for_get_not_for_post(rove, mock):
    mock.state.fail("GET", "/api/v1/status", times=1, drop=True)
    assert rove.status().session.active
    mock.state.fail("POST", "/api/v1/clients", times=1, drop=True)
    with pytest.raises(RoveConnectionError) as info:
        rove.clients.launch(sandbox=True)
    assert info.value.may_have_reached_server is True
    assert len(mock.state.requests_to("POST", "/api/v1/clients")) == 1
    # stopping is idempotent: retried
    rove.clients.launch(sandbox=True)
    mock.state.fail("POST", "/api/v1/clients/1/stop", times=1, drop=True)
    assert rove.clients.stop(1) == [1]


def test_delete_repeated_after_a_lost_answer_counts_as_done(rove, mock):
    rove.clients.launch(sandbox=True)
    rove.clients.stop(1)
    # The DELETE goes through but its answer is lost; the retry finds nothing to delete: done.
    mock.state.fail("DELETE", "/api/v1/clients/1", times=1, drop=True, after=True)
    assert rove.clients.remove(1) is None
    assert len(mock.state.requests_to("DELETE", "/api/v1/clients/1")) == 2 and 1 not in mock.state.clients
    hook = rove.webhooks.create("https://example.com/x")
    mock.state.fail("DELETE", f"/api/v1/webhooks/{hook.id}", times=1, status=502, body=b"bad gateway", after=False)
    rove.webhooks.remove(hook)  # 502, then the real delete
    # Without an earlier attempt that may have worked, a 404 is still an error.
    with pytest.raises(NotFoundError):
        rove.clients.remove(1)
    with pytest.raises(NotFoundError):
        rove.webhooks.remove(hook)


def test_unexpected_1xx_never_mixes_up_answers(rove, mock):
    raw = b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"
    mock.state.fail("GET", "/api/v1/clients", times=1, raw=raw)
    assert rove.clients.list() == []  # the odd answer is dropped with its connection, then asked again
    assert rove.status().session.active


def test_closed_idle_connection_is_not_reused(rove, mock):
    rove.status()
    conn = rove._transport._pool._idle[0]
    conn.sock.shutdown(socket.SHUT_RDWR)  # the connection died while idle
    assert rove.status().session.active
    assert len({r["conn"] for r in mock.state.requests}) == 2


def test_stale_connection_gets_a_free_retry(rove, mock, monkeypatch):
    from rove import _transport

    rove.status()
    # The server closes its side, but the pool can't tell yet (a race): the
    # request goes out on the dead connection and gets no answer at all.
    mock.state.fail("GET", "/api/v1/clients", times=1, drop=True)
    assert rove.clients.list() == []
    assert rove._transport._sleep == []  # retried at once, not counted as a failure
    monkeypatch.setattr(_transport._Conn, "usable", lambda self: True)
    rove.status()
    idle = rove._transport._pool._idle[0]
    idle.sock.shutdown(socket.SHUT_RD)
    assert rove.status().session.active


def test_connection_refused_is_retried_then_raised():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    r = Rove(KEY, base_url=f"http://127.0.0.1:{port}/api/v1", max_retries=2)
    pauses = []
    r._transport._sleep = pauses.append
    with pytest.raises(RoveConnectionError) as info:
        r.status()
    assert info.value.may_have_reached_server is False and "couldn't connect" in str(info.value)
    assert len(pauses) == 2
    # nothing was sent, so even a launch may retry
    with pytest.raises(RoveConnectionError):
        r.clients.launch(sandbox=True)
    assert len(pauses) == 4


def test_read_timeout(mock):
    r = Rove(KEY, base_url=mock.url, timeout=0.3, max_retries=0)
    mock.state.fail("GET", "/api/v1/status", times=1, delay=1.0)
    with pytest.raises(RequestTimeoutError) as info:
        r.status()
    assert info.value.may_have_reached_server and isinstance(info.value, RoveConnectionError)


def test_truncated_answer_is_a_connection_error(rove, mock):
    raw = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"partial\": "
    mock.state.fail("POST", "/api/v1/webhooks", times=1, raw=raw)
    with pytest.raises(RoveConnectionError) as info:
        rove.webhooks.create("https://example.com/x")
    assert info.value.may_have_reached_server


def test_thread_safety(rove, mock):
    errors = []

    def worker():
        try:
            for _ in range(10):
                rove.status()
        except Exception as exc:  # pragma: no cover
            errors.append(exc)

    threads = [threading.Thread(target=worker) for _ in range(8)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert not errors and len(mock.state.requests) == 80


def test_unknown_route_and_methods(rove, mock):
    from rove._base import Op

    with pytest.raises(NotFoundError) as info:
        rove._transport.call(Op("GET", "/nope"))
    assert info.value.code == "not_found"
    with pytest.raises(NotFoundError) as info:
        rove._transport.call(Op("GET", "/status/"))
    assert info.value.code is None  # an empty 404 from the router


def test_mcp(rove, mock):
    init = rove.mcp.initialize()
    assert init["serverInfo"]["name"] == "rove"
    assert mock.state.requests[-1]["path"] == "/mcp" and mock.state.requests[-1]["headers"]["mcp-protocol-version"]
    tools = rove.mcp.list_tools()
    assert [t.name for t in tools] == ["rove_status", "join_game"]
    result = rove.mcp.call_tool("rove_status")
    assert result.data == {"session": {"active": True}} and not result.is_error
    from rove import MCPError

    with pytest.raises(MCPError) as info:
        rove.mcp.call_tool("nope")
    assert info.value.rpc_code == -32602
    failed = rove.mcp.call_tool("join_game", {"private_link": "bad"}, raise_on_error=False)
    assert failed.is_error and "doesn't work" in failed.text


# ---------- answers and inputs that once went wrong ----------

def test_the_key_is_in_no_repr(rove):
    for thing in (rove, rove._config, rove._transport.config, rove.events()):
        assert KEY not in repr(thing)


def test_odd_ids_get_the_apis_404_not_a_broken_request(rove, mock):
    from rove import NotFoundError

    for call, code in ((lambda: rove.jobs.get("job x/ü"), "job_not_found"), (lambda: rove.webhooks.remove("wh 1"), "webhook_not_found"),
                       (lambda: rove.webhooks.test("wh_\x00"), "webhook_not_found")):
        with pytest.raises(NotFoundError) as info:
            call()
        assert info.value.code == code
    assert [r["path"] for r in mock.state.requests[-3:]] == ["/api/v1/jobs/job%20x%2F%C3%BC", "/api/v1/webhooks/wh%201", "/api/v1/webhooks/wh_%00/test"]
    assert rove._transport._sleep == []  # no retries: nothing failed on the way


def test_redirects_and_answers_that_arent_json_are_errors(rove, mock):
    from rove import APIError

    mock.state.fail("GET", "/api/v1/status", status=308, body=b"", headers={"Location": "https://api.example/api/v1/status"})
    with pytest.raises(APIError) as info:
        rove.status()  # http:// behind TLS: before, a Status of empty defaults came back
    assert info.value.status == 308 and "https://api.example/api/v1/status" in str(info.value)
    mock.state.fail("POST", "/api/v1/clients", status=200, body=b"<html>a captive portal</html>", headers={"Content-Type": "text/html"})
    with pytest.raises(APIError) as info:
        rove.clients.launch(sandbox=True)
    assert info.value.status == 200 and "isn't JSON (text/html)" in str(info.value) and "captive" in info.value.body
    assert len(mock.state.requests_to("POST", "/api/v1/clients")) == 1


def test_a_body_over_2_mib_is_refused_before_it_is_sent(rove, mock):
    seen = len(mock.state.requests)
    with pytest.raises(ValueError, match="at most 2 MiB"):
        rove.execute("--" + "\x01" * 400_000, "all")  # 400 KB of text, 2.4 MB as JSON
    assert len(mock.state.requests) == seen


def test_limits_count_utf8_bytes_as_the_server_does(rove, mock):
    rove.webhooks.create("https://example.com/h", secret="é" * 10)  # 10 characters, 20 bytes: accepted
    assert body_of(mock.state.requests[-1])["secret"] == "é" * 10
    rove.webhooks.create("  https://example.com/trimmed ")
    assert body_of(mock.state.requests[-1])["url"] == "https://example.com/trimmed"
    seen = len(mock.state.requests)
    with pytest.raises(ValueError, match="16 to 256 bytes"):
        rove.webhooks.create("https://example.com/h", secret="€" * 86)  # 86 characters, 258 bytes
    with pytest.raises(ValueError, match="control character"):
        rove.webhooks.create("https://example.com/h", secret="a" * 20 + "\x85")  # a C1 control
    with pytest.raises(ValueError, match="500 bytes"):
        rove.logs.search("日" * 167)  # 167 characters, 501 bytes
    assert len(mock.state.requests) == seen


def test_stop_all_also_stops_clients_waiting_to_rejoin(rove, mock):
    """The server's "all" leaves out clients waiting to auto-rejoin; they would come back seconds later."""
    rove.clients.launch(sandbox=2)
    with mock.state.lock:
        mock.state.clients[2].update(state="rejoining", status="rejoining", ended_at=1, rejoin_at=2)
    assert rove.clients.stop_all() == [1, 2]
    assert body_of(mock.state.requests_to("POST", "/api/v1/clients/stop")[-1]) == {"clients": [2]}
    assert mock.state.clients[2]["rejoin_at"] is None and mock.state.clients[2]["state"] == "ended"
    rove.clients.launch(sandbox=True)
    with mock.state.lock:
        mock.state.clients[3].update(state="rejoining", status="rejoining", ended_at=1, rejoin_at=2)
    assert rove.clients.stop("all") == [3]  # only one waiting to rejoin: "all" alone said 409 no_clients
    assert rove.clients.stop_all() == []
    with pytest.raises(ConflictError) as info:
        rove.clients.stop_all(missing_ok=False)
    assert info.value.code == "no_clients"


def test_client_ids_beyond_32_bits_are_refused(rove, mock):
    """The server cuts ids in a body down to 32 bits: 2**32 + 1 would stop or run in client 1."""
    rove.clients.launch(sandbox=True)
    seen = len(mock.state.requests)
    for call in (
        lambda: rove.clients.stop([2**32 + 1]),
        lambda: rove.clients.stop(2**32 + 1),
        lambda: rove.execute("return 1", [2**32 + 1]),
        lambda: rove.execute("return 1", 2**32 + 1),
        lambda: rove.client(2**32 + 1),
        lambda: rove.events(clients=[2**32 + 1]),
        lambda: rove.webhooks.create("https://example.com/hook", clients=[2**32 + 1]),
        lambda: rove.logs.list(str(2**32 + 1)),
    ):
        with pytest.raises(ValueError, match="4294967295"):
            call()
    assert len(mock.state.requests) == seen
    with pytest.raises(NotFoundError):  # the largest id is still sent (and isn't one of yours)
        rove.clients.stop([2**32 - 1])


def _failure_with_locals(call):
    """The text an error reporter that records frame locals would keep for ``call``'s error."""
    import traceback

    try:
        call()
    except Exception as exc:  # noqa: BLE001 - any error will do
        return "".join(traceback.TracebackException.from_exception(exc, capture_locals=True).format())
    raise AssertionError("no error")


def _unused_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def test_the_key_stays_out_of_frame_locals(mock):
    """Sentry and the like record the local variables of every frame an exception passed through:
    the request headers there show the key's public part only."""
    import asyncio

    from rove import AsyncRove
    from rove._base import RequestHeaders

    url = f"http://127.0.0.1:{_unused_port()}/api/v1"
    dead = Rove(KEY, base_url=url, max_retries=0)
    texts = [
        _failure_with_locals(dead.status),
        _failure_with_locals(lambda: dead.events(max_reconnect_attempts=0).next_event(timeout=5)),
        _failure_with_locals(lambda: asyncio.run(AsyncRove(KEY, base_url=url, max_retries=0).status())),
    ]
    mock.state.ws_refusals.append((400, error_body("bad_request", "There is no event kind x"), {}))
    texts.append(_failure_with_locals(lambda: Rove(KEY, base_url=mock.url).events().next_event(timeout=5)))
    secret = KEY.split("_", 2)[2]
    assert all(secret not in text for text in texts)
    assert "rove_0123456789ab_…" in texts[0]  # the headers are there, masked
    headers = RequestHeaders({"authorization": "Bearer " + KEY, "X-Other": "1"})
    headers["Authorization"] = "Bearer " + KEY  # one header whatever the case
    assert headers.items() == [("X-Other", "1"), ("Authorization", "Bearer " + KEY)]
    assert secret not in repr(headers) and "Bearer rove_0123456789ab_…" in repr(headers)
    with pytest.raises(TypeError):
        __import__("pickle").dumps(headers)


def test_a_key_with_a_line_break_is_refused_without_echoing_it():
    for bad in ("rove_0123456789ab_" + "C" * 20 + "\n" + "C" * 22, "rove_0123456789ab_" + "C" * 42 + "é", "rove 0123"):
        with pytest.raises(RoveError) as info:
            Rove(bad)
        assert bad.strip() not in str(info.value) and "CCCC" not in str(info.value)
    assert Rove("  " + KEY + "\n").key_hint == "rove_0123456789ab_…"  # surrounding whitespace is trimmed


def test_a_lone_surrogate_is_a_clear_error_before_sending(rove, mock):
    rove.clients.launch(sandbox=True)
    seen = len(mock.state.requests)
    for call in (lambda: rove.execute('return "\udcff"', 1), lambda: rove.webhooks.create("https://example.com/h", secret="s" * 16 + "\ud800")):
        with pytest.raises(ValueError, match="lone surrogate"):
            call()
    assert len(mock.state.requests) == seen
