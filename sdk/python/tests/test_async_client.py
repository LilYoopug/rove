"""AsyncRove against the mock API: every method, errors and retries."""

import asyncio
import json

import pytest
from conftest import run
from mock_server import KEY, READ_ONLY_KEY, error_body

from rove import (
    AsyncRove,
    AuthenticationError,
    ClientEndedError,
    ConflictError,
    JobError,
    JobTimeoutError,
    NotFoundError,
    NotLinkedError,
    PermissionDeniedError,
    RejectedError,
    RequestTimeoutError,
    RoveConnectionError,
    ServerError,
    SessionEndedError,
    WaitTimeoutError,
)


def body_of(req):
    return json.loads(req["body"]) if req["body"] else None


def test_everything_async(arove_factory, mock):
    async def main():
        rove = arove_factory()
        async with rove:
            assert (await rove.index()).version == 1
            status = await rove.status()
            assert status.session.active and status.key.id == "0123456789ab"
            assert await rove.clients.list() == []
            launch = await rove.clients.launch(sandbox=True, wait=True)
            assert [c.id for c in launch.clients] == [1] and launch.clients[0].ready
            two = await rove.clients.sandbox(2)
            assert two.client_ids == [2, 3]
            assert (await rove.clients.get(2)).sandbox
            h = rove.client(2)
            assert (await h.get()).id == 2 and (await h.wait_ready()).ready
            mock.state.on_execute = lambda s, c: {"values": [{"type": "number", "value": str(c)}]}
            job = await rove.execute("return 1")
            assert [r.value for r in job.clients] == [1, 2, 3]
            assert (await h.execute("return 1")).value == 2
            assert await h.eval("return 1") == 2
            job = await rove.execute("return 1", wait=False)
            assert job.state == "running"
            assert (await rove.jobs.wait(job.id)).done
            assert (await rove.jobs.get(job)).done
            mock.state.job_running_polls = 2
            assert (await rove.execute("return 1", poll_interval=0.05)).done
            mock.state.job_running_polls = 0
            # logs
            for i in range(5):
                mock.state.add_line(2, f"l{i}")
            page = await rove.logs.list(2, limit=2)
            assert [l.text for l in page] == ["l0", "l1"] and page.more
            assert [l.text async for l in rove.logs.iter(2, page_size=2)] == [f"l{i}" for i in range(5)]
            assert [l.text for l in await rove.logs.tail(2, 2)] == ["l3", "l4"]
            assert [l.text for l in (await rove.logs.search("l3")).lines] == ["l3"]
            assert [l.text async for l in rove.logs.search_iter("l")] == ["l4", "l3", "l2", "l1", "l0"]
            got = []
            async for line in rove.logs.follow(2, tail=1, timeout=0.3, poll_interval=0.05):
                got.append(line.text)
            assert got == ["l4"]
            assert [l.text async for l in h.follow_logs(after=3, timeout=0.2, poll_interval=0.05)] == ["l3", "l4"]
            assert len(await h.logs()) == 5
            # accounts
            assert [a.label for a in await rove.accounts.list()] == ["Main", "Alt", "Old"]
            assert (await rove.accounts.get("Alt")).user_id == 43
            # webhooks
            hook = await rove.webhooks.create("https://example.com/h", events=["job"])
            assert hook.secret and len(await rove.webhooks.list()) == 1
            assert (await rove.webhooks.get(hook.id)).events == ["job"]
            assert (await rove.webhooks.test(hook.id)).delivered
            await rove.webhooks.remove(hook.id)
            with pytest.raises(NotFoundError):
                await rove.webhooks.get(hook.id)
            # stop, rejoin, remove
            with pytest.raises(RejectedError):
                await h.rejoin()
            assert await h.stop() == [2]
            with pytest.raises(ClientEndedError):
                await h.wait_ready()
            assert await rove.clients.stop([3]) == [3]
            assert await rove.clients.stop("all") == [1]
            assert await rove.clients.stop_all() == []
            await h.remove()
            assert await rove.clients.remove_ended() == [1, 3]
            with pytest.raises(NotFoundError):
                await rove.clients.get(2)
            # game launch + rejoin + private link through MCP
            g = await rove.clients.launch(1818, accounts=["Main"])
            r = await rove.clients.rejoin(g.clients[0], same_server=True)
            assert r.replaces == g.clients[0].id
            p = await rove.clients.launch(private_link="https://x/share?code=1", account="Main")
            assert p.raw["via"] == "mcp" and len(p.clients) == 1
            with pytest.raises(RejectedError):
                await rove.clients.launch(private_link="bad")
            assert [t.name for t in await rove.mcp.list_tools()] == ["rove_status", "join_game"]
            assert (await rove.mcp.call_tool("rove_status")).data["session"]["active"]
            assert (await rove.mcp.initialize())["serverInfo"]["name"] == "rove"

    run(main())


def test_async_errors_and_retries(arove_factory, mock):
    async def main():
        rove = arove_factory()
        mock.state.fail("GET", "/api/v1/status", times=1, status=429, body=error_body("rate_limited", "slow", 3), headers={"Retry-After": "3"})
        assert (await rove.status()).session.active
        assert rove._transport._sleep == [3.0]
        mock.state.fail("GET", "/api/v1/clients", times=1, drop=True)
        assert await rove.clients.list() == []
        mock.state.fail("POST", "/api/v1/clients", times=1, drop=True)
        with pytest.raises(RoveConnectionError) as info:
            await rove.clients.launch(sandbox=True)
        assert info.value.may_have_reached_server
        mock.state.fail("GET", "/api/v1/clients", times=4, status=500, body=error_body("internal", "boom"))
        with pytest.raises(ServerError):
            await rove.clients.list()
        await rove.clients.launch(sandbox=True)
        mock.state.on_execute = lambda s, c: {"status": "error", "error": "script:1: boom"}
        with pytest.raises(JobError):
            await rove.execute("x", raise_on_error=True)
        mock.state.job_running_polls = 99
        with pytest.raises(JobTimeoutError):
            await rove.execute("x", timeout=0.2, poll_interval=0.05)
        mock.state.job_running_polls = 0
        mock.state.clients[1].update(state="starting")
        with pytest.raises(WaitTimeoutError):
            await rove.clients.wait_ready(1, timeout=0.2, poll_interval=0.05)
        with pytest.raises(ConflictError):
            await rove.clients.remove(1)
        await rove.clients.stop(1)
        mock.state.fail("DELETE", "/api/v1/clients/1", times=1, drop=True, after=True)
        assert await rove.clients.remove(1) is None  # done, though its answer was lost
        with pytest.raises(NotFoundError):
            await rove.clients.remove(1)
        mock.state.session = "ended"
        with pytest.raises(SessionEndedError):
            await rove.clients.list()
        with pytest.raises(NotLinkedError):
            await rove.clients.list()
        assert (await rove.status()).session.linked is False
        await rove.close()
        bad = arove_factory(key="rove_000000000000_" + "C" * 43)
        with pytest.raises(AuthenticationError):
            await bad.status()
        ro = arove_factory(key=READ_ONLY_KEY)
        with pytest.raises(PermissionDeniedError):
            await ro.execute("return 1")
        slow = arove_factory(timeout=0.3, max_retries=0)
        mock.state.fail("GET", "/api/v1/status", times=1, delay=1.0)
        with pytest.raises(RequestTimeoutError):
            await slow.status()
        for client in (bad, ro, slow):
            await client.close()

    run(main())


def test_async_keep_alive_and_concurrency(arove_factory, mock):
    async def main():
        rove = arove_factory()
        for _ in range(4):
            await rove.status()
        assert len({r["conn"] for r in mock.state.requests}) == 1
        results = await asyncio.gather(*(rove.status() for _ in range(10)))
        assert all(s.session.active for s in results)
        await rove.close()

    run(main())


def test_async_client_survives_a_new_event_loop(arove_factory, mock):
    rove = arove_factory()
    run(rove.status())
    # the pooled connection belongs to the old loop; a new loop must not reuse it
    assert run(rove.status()).session.active
    run(rove.close())


def test_async_validation_before_requests(arove_factory, mock):
    async def main():
        rove = arove_factory()
        before = len(mock.state.requests)
        with pytest.raises(ValueError):
            await rove.clients.launch(sandbox=0)
        with pytest.raises(ValueError):
            await rove.execute("")
        with pytest.raises(ValueError):
            await rove.webhooks.create("https://x", events=[])
        assert len(mock.state.requests) == before
        await rove.close()

    run(main())


def test_missing_key(monkeypatch):
    monkeypatch.delenv("ROVE_API_KEY", raising=False)
    monkeypatch.delenv("ROVE_KEY", raising=False)
    from rove import RoveError

    with pytest.raises(RoveError):
        AsyncRove()
    assert KEY not in repr(AsyncRove(KEY))
