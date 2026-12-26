"""The event stream against the mock's WebSocket: typed events, pings, reconnects, resync, backfill, refusals."""

import asyncio
import threading
import time

import pytest
from conftest import run
from mock_server import READ_ONLY_KEY, client_view, error_body, ws_frame

from rove import (
    AuthenticationError,
    BadRequestError,
    BatchEvent,
    ClientEvent,
    ClientsEvent,
    ClosingEvent,
    ConnectedEvent,
    DisconnectedEvent,
    EventStreamError,
    GapEvent,
    HelloEvent,
    JobEvent,
    NotLinkedError,
    OutputEvent,
    PermissionDeniedError,
    PongEvent,
    Rove,
    ServerError,
    SessionEvent,
    UnknownEvent,
)


def collect_until(stream, pred, timeout=5.0):
    got = []
    end = time.time() + timeout
    while time.time() < end:
        e = stream.next_event(timeout=max(0.01, end - time.time()))
        if e is None:
            if stream.finished:
                break
            continue
        got.append(e)
        if pred(e):
            return got
    raise AssertionError(f"no matching event; got {[x.type for x in got]}")


def types(events):
    return [e.type for e in events]


def test_connect_and_typed_events(rove, mock):
    rove.clients.launch(sandbox=True)
    with rove.events() as stream:
        first = collect_until(stream, lambda e: isinstance(e, ClientsEvent))
        assert types(first) == ["connected", "hello", "session", "clients"]
        assert isinstance(first[0], ConnectedEvent) and not first[0].reconnect
        hello = first[1]
        assert isinstance(hello, HelloEvent) and hello.key.id == "0123456789ab" and hello.clients is None
        assert isinstance(first[2], SessionEvent) and first[2].state == "active"
        assert [c.id for c in first[3].clients] == [1] and first[3].clients[0].sandbox
        assert stream.connected and stream.hello is hello
        sock = mock.state.wait_sockets(1)[0]
        assert sock.query == {}
        mock.state.broadcast({"type": "client", "change": "updated", "client": client_view(1, status="leaving")})
        mock.state.broadcast({"type": "output", "client": 1, "lines": [{"seq": 5, "ts": 1, "level": "print", "text": "hi"}], "dropped": 3})
        mock.state.broadcast({"type": "job", "job": {"job": "job_1", "state": "done", "created": 1, "finished": 2, "clients": []}})
        mock.state.broadcast({"type": "batch", "batch": {"id": "b", "total": 1, "launched": 1, "failed": 0, "done": True, "cancelled": False, "current": "", "note": ""}})
        mock.state.broadcast({"type": "gap"})
        mock.state.broadcast({"type": "something_new", "x": 1})
        got = collect_until(stream, lambda e: e.type == "something_new")
        assert types(got) == ["client", "output", "job", "batch", "gap", "something_new"]
        c, o, j, b, g, u = got
        assert isinstance(c, ClientEvent) and c.change == "updated" and c.client.leaving and not c.resynced
        assert isinstance(o, OutputEvent) and o.lines[0].text == "hi" and o.dropped == 3 and not o.backfilled
        assert isinstance(j, JobEvent) and j.job.id == "job_1"
        assert isinstance(b, BatchEvent) and b.batch.done
        assert isinstance(g, GapEvent) and isinstance(u, UnknownEvent) and u.raw["x"] == 1
        assert all(e.at > 0 for e in got)
        assert stream.known_clients[1].status == "leaving"


def test_filters_in_the_query(rove, mock):
    with rove.events(kinds=["client", "job"], clients=[1, 2]) as stream:
        collect_until(stream, lambda e: e.type == "hello")
        sock = mock.state.wait_sockets(1)[0]
        assert sock.query == {"kinds": "client,job", "clients": "1,2"}
    with pytest.raises(ValueError):
        rove.events(kinds=["nope"])
    # a filter the server refuses
    mock.state.ws_refusals.append((400, error_body("bad_request", "There is no event kind x; kinds are client, output, job, batch"), {}))
    with pytest.raises(BadRequestError):
        next(iter(rove.events(kinds=["client"])))


def test_pings_and_pongs(rove, mock):
    with rove.events(ping_interval=0.2) as stream:
        collect_until(stream, lambda e: e.type == "clients")
        sock = mock.state.wait_sockets(1)[0]
        # the server's WebSocket ping is answered with a pong carrying its payload
        sock.send_raw(ws_frame(0x9, b"heartbeat"))
        # automatic {"type":"ping"} keepalives: their pongs are not shown
        time.sleep(0.7)
        assert stream.next_event(timeout=0.3) is None
        assert mock.state.pings_received >= 2 and b"heartbeat" in sock.pongs
        # a ping you send yourself does come back as an event
        stream.ping()
        got = collect_until(stream, lambda e: isinstance(e, PongEvent), timeout=3)
        assert isinstance(got[-1], PongEvent)


def test_reconnect_resyncs_clients_and_backfills_output(rove, mock):
    rove.clients.launch(sandbox=2)
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    mock.state.broadcast({"type": "output", "client": 1, "lines": [mock.state.add_line(1, "before")]})
    collect_until(stream, lambda e: e.type == "output")
    # while we're gone: client 1 ends, client 2 is removed, client 3 appears, client 1 prints
    mock.state.answer_pings = True
    with mock.state.lock:
        mock.state.drop_sockets()
        time.sleep(0.2)
        mock.state.clients[1].update(state="ended", status="ended", ended_at=1, end_reason="Left the game")
        del mock.state.clients[2]
        mock.state.clients[3] = client_view(3)
        mock.state.add_line(1, "missed 1")
        mock.state.add_line(1, "missed 2", level="warn")
        mock.state.add_line(1, "-- API: x", level="input")
    got = collect_until(stream, lambda e: isinstance(e, OutputEvent) and e.backfilled, timeout=10)
    kinds = types(got)
    assert kinds[:2] == ["disconnected", "connected"]
    d, c = got[0], got[1]
    assert isinstance(d, DisconnectedEvent) and d.will_reconnect and d.delay is not None
    assert isinstance(c, ConnectedEvent) and c.reconnect
    resynced = [(e.change, e.client.id) for e in got if isinstance(e, ClientEvent)]
    assert resynced == [("ended", 1), ("added", 3), ("removed", 2)]
    assert all(e.resynced for e in got if isinstance(e, ClientEvent))
    out = got[-1]
    assert out.client == 1 and [l.text for l in out.lines] == ["missed 1", "missed 2"] and all(l.client is None for l in out.lines)
    assert any(r["path"] == "/api/v1/logs" and r["query"].get("after") == "1" for r in mock.state.requests)
    # the same line coming live again isn't repeated; a higher repeat count is
    line = mock.state.lines[1]
    mock.state.broadcast({"type": "output", "client": 1, "lines": [{k: v for k, v in line.items() if k != "client"}]})
    mock.state.broadcast({"type": "output", "client": 1, "lines": [dict({k: v for k, v in line.items() if k != "client"}, repeat=2)]})
    got = collect_until(stream, lambda e: isinstance(e, OutputEvent))
    assert got[-1].lines[0].repeat == 2
    stream.close()
    assert stream.finished


def test_reconnect_off_ends_the_stream(rove, mock):
    stream = rove.events(reconnect=False)
    collect_until(stream, lambda e: e.type == "clients")
    mock.state.drop_sockets()
    got = collect_until(stream, lambda e: isinstance(e, DisconnectedEvent))
    assert not got[-1].will_reconnect and got[-1].code == 1006
    assert stream.next_event(timeout=0.5) is None and stream.finished


def test_server_close_without_code_is_1005_and_reconnects(rove, mock):
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    mock.state.wait_sockets(1)[0].send_raw(ws_frame(0x8, b""))
    got = collect_until(stream, lambda e: isinstance(e, ConnectedEvent))
    d = next(e for e in got if isinstance(e, DisconnectedEvent))
    assert d.code == 1005 and d.will_reconnect
    stream.close()


def test_closing_revoked_stops_reconnecting(rove, mock):
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    sock = mock.state.wait_sockets(1)[0]
    sock.send_json({"type": "closing", "reason": "revoked"})
    sock.send_raw(ws_frame(0x8, b""))
    got = collect_until(stream, lambda e: isinstance(e, DisconnectedEvent))
    assert isinstance(got[0], ClosingEvent) and got[0].reason == "revoked"
    assert not got[-1].will_reconnect and got[-1].error is None
    assert stream.next_event(timeout=0.3) is None and stream.finished
    assert mock.state.connections == 1


def test_handshake_refusals(rove, mock, ro_rove):
    bad = Rove("rove_000000000000_" + "C" * 43, base_url=mock.url)
    with pytest.raises(AuthenticationError):
        list(bad.events())
    mock.state.keys[READ_ONLY_KEY]["scopes"] = []
    with pytest.raises(PermissionDeniedError):
        next(iter(ro_rove.events()))
    mock.state.session = "not_linked"
    with pytest.raises(NotLinkedError):
        next(iter(rove.events()))


def test_not_linked_can_be_waited_out(rove, mock):
    mock.state.session = "not_linked"
    stream = rove.events(retry_not_linked=True, reconnect_delay=0.05, max_reconnect_delay=0.1)
    got = [stream.next_event(timeout=2)]
    assert isinstance(got[0], DisconnectedEvent) and "not_linked" in got[0].error and got[0].will_reconnect
    mock.state.session = "active"
    got = collect_until(stream, lambda e: isinstance(e, ConnectedEvent))
    stream.close()


def test_socket_limit_waits_retry_after(rove, mock):
    mock.state.ws_refusals.append((429, error_body("rate_limited", "At most 3 event sockets at once", 1), {"Retry-After": "1"}))
    stream = rove.events()
    first = stream.next_event(timeout=3)
    assert isinstance(first, DisconnectedEvent) and first.delay == 1.0
    t0 = time.time()
    collect_until(stream, lambda e: isinstance(e, ConnectedEvent), timeout=5)
    assert time.time() - t0 >= 0.9
    stream.close()


def test_gives_up_after_max_reconnect_attempts(rove, mock):
    for _ in range(5):
        mock.state.ws_refusals.append((503, error_body("disabled", "Rove's API is switched off right now"), {}))
    stream = rove.events(max_reconnect_attempts=2, reconnect_delay=0.01)
    with pytest.raises(ServerError):
        for _ in stream:
            pass
    assert stream.finished


def test_idle_connection_is_replaced(rove, mock):
    stream = rove.events(idle_timeout=0.4, ping_interval=None, reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    got = collect_until(stream, lambda e: isinstance(e, ConnectedEvent), timeout=5)
    d = next(e for e in got if isinstance(e, DisconnectedEvent))
    assert "nothing received" in d.error
    stream.close()


def test_fragmented_server_message(rove, mock):
    with rove.events() as stream:
        collect_until(stream, lambda e: e.type == "clients")
        sock = mock.state.wait_sockets(1)[0]
        payload = b'{"type":"gap","at":1,"note":"' + "é".encode() * 3000 + b'"}'
        sock.send_raw(ws_frame(0x1, payload[:5], fin=False) + ws_frame(0x9, b"x") + ws_frame(0x0, payload[5:4000], fin=False) + ws_frame(0x0, payload[4000:]))
        got = collect_until(stream, lambda e: e.type == "gap")
        assert got[-1].raw["note"] == "é" * 3000


def test_protocol_error_from_server_reconnects(rove, mock):
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    mock.state.wait_sockets(1)[0].send_raw(ws_frame(0x1, b"x", rsv=4))  # RSV1 set
    got = collect_until(stream, lambda e: isinstance(e, ConnectedEvent))
    d = next(e for e in got if isinstance(e, DisconnectedEvent))
    assert d.code == 1002 and "reserved bits" in d.error
    stream.close()


def test_close_from_another_thread(rove, mock):
    stream = rove.events()
    seen = []

    def reader():
        for e in stream:
            seen.append(e)

    t = threading.Thread(target=reader)
    t.start()
    sock = mock.state.wait_sockets(1)[0]
    time.sleep(0.2)
    stream.close()
    t.join(5)
    assert not t.is_alive()
    assert sock.client_close is not None and sock.client_close[:2] == b"\x03\xe8"  # 1000
    assert isinstance(seen[-1], DisconnectedEvent) and not seen[-1].will_reconnect


def test_callbacks_run_start_and_wait(rove, mock):
    rove.clients.launch(sandbox=True)
    stream = rove.events(kinds=["client"])
    seen = []
    stream.on("client", lambda e: seen.append(("client", e.change)))

    @stream.on("*")
    def everything(e):
        seen.append(("*", e.type))

    stream.start()
    mock.state.wait_sockets(1)
    time.sleep(0.2)
    rove.clients.stop(1)
    end = time.time() + 5
    while ("client", "ended") not in seen and time.time() < end:
        time.sleep(0.02)
    stream.close()
    assert ("client", "ended") in seen and ("*", "hello") in seen and stream.error is None
    # a handler that raises stops run() and the exception comes out
    stream = rove.events()

    def boom(e):
        if e.type == "clients":
            raise RuntimeError("handler failed")

    with pytest.raises(RuntimeError, match="handler failed"):
        stream.run(boom)
    assert stream.closed
    # ...unless on_error takes it
    stream = rove.events()
    errors = []

    def stop_after(exc, event):
        errors.append((str(exc), event.type))
        stream.close()

    stream.run(boom, on_error=stop_after)
    assert errors == [("handler failed", "clients")]
    # wait() for one event
    with rove.events() as stream:
        assert stream.wait(lambda e: e.type == "session", timeout=3).state == "active"
        assert stream.wait(lambda e: e.type == "job", timeout=0.3) is None


def test_ping_when_not_connected(rove):
    with pytest.raises(EventStreamError):
        rove.events().ping()


# ---------- asyncio ----------

def test_async_stream(arove_factory, mock):
    async def main():
        rove = arove_factory()
        await rove.clients.launch(sandbox=True)
        stream = rove.events(reconnect_delay=0.05)
        got = []
        async for e in stream:
            got.append(e)
            if e.type == "clients":
                break
        assert types(got) == ["connected", "hello", "session", "clients"]
        mock.state.broadcast({"type": "output", "client": 1, "lines": [mock.state.add_line(1, "a")]})
        e = await stream.wait(lambda e: e.type == "output", timeout=3)
        assert e.lines[0].text == "a"
        await stream.ping()
        assert isinstance(await stream.wait(lambda e: e.type == "pong", timeout=3), PongEvent)
        # drop: reconnect, resync and backfill
        mock.state.drop_sockets()
        await asyncio.sleep(0.2)
        mock.state.add_line(1, "while away")
        mock.state.clients[1].update(state="ended", ended_at=5)
        got = []
        while True:
            e = await stream.next_event(timeout=5)
            assert e is not None
            got.append(e)
            if isinstance(e, OutputEvent) and e.backfilled:
                break
        assert types(got)[:2] == ["disconnected", "connected"] and got[1].reconnect
        assert [(e.change, e.client.id) for e in got if isinstance(e, ClientEvent)] == [("ended", 1)]
        assert [l.text for l in got[-1].lines] == ["while away"]
        assert await stream.next_event(timeout=0.2) is None  # timed out, still connected
        assert stream.connected
        await stream.close()
        assert stream.finished
        # callbacks and start()
        stream = rove.events()
        seen = []

        async def on_job(e):
            seen.append(e.job.id)

        stream.on("job", on_job)
        stream.start()
        await asyncio.sleep(0.3)
        mock.state.broadcast({"type": "job", "job": {"job": "job_9", "state": "done", "clients": []}})
        for _ in range(100):
            if seen:
                break
            await asyncio.sleep(0.02)
        await stream.close()
        assert seen == ["job_9"] and stream.error is None
        # refusals raise
        bad = arove_factory(key="rove_000000000000_" + "C" * 43)
        with pytest.raises(AuthenticationError):
            async for _ in bad.events():
                pass
        mock.state.session = "not_linked"
        with pytest.raises(NotLinkedError):
            async with rove.events() as s:
                await s.next_event()
        mock.state.session = "active"
        # closing: no reconnect
        stream = rove.events(reconnect_delay=0.05)
        await stream.wait(lambda e: e.type == "clients", timeout=3)
        sock = mock.state.wait_sockets(1)[0]
        sock.send_json({"type": "closing", "reason": "revoked"})
        sock.send_raw(ws_frame(0x8, b""))
        rest = [e async for e in stream]
        assert types(rest) == ["closing", "disconnected"] and not rest[-1].will_reconnect
        await rove.close()
        await bad.close()

    run(main())


def test_async_close_while_another_task_reads(arove_factory, mock):
    async def main():
        rove = arove_factory()
        stream = rove.events()
        seen = []

        async def reader():
            async for e in stream:
                seen.append(e)

        task = asyncio.ensure_future(reader())
        await asyncio.sleep(0.3)
        sock = mock.state.wait_sockets(1)[0]
        await stream.close()
        await asyncio.wait_for(task, 5)
        assert sock.client_close is not None and isinstance(seen[-1], DisconnectedEvent)
        await rove.close()

    run(main())


def test_a_new_sessions_lines_arent_taken_for_old_ones(rove, mock):
    """The socket follows a relink to a new session by itself (a second ``clients`` snapshot on the same
    socket), and seq numbers start at 1 again there: the same seq is a different line."""
    stream = rove.events(kinds=["output", "client"], reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    old = {"seq": 7, "ts": 1_000, "level": "print", "text": "old session"}
    mock.state.broadcast({"type": "output", "client": 1, "lines": [old]})
    collect_until(stream, lambda e: isinstance(e, OutputEvent))
    mock.state.broadcast({"type": "clients", "clients": []})
    mock.state.broadcast({"type": "output", "client": 1, "lines": [dict(old, ts=2_000, text="new session")]})
    mock.state.broadcast({"type": "output", "client": 1, "lines": [dict(old, ts=2_000, text="new session")]})  # a real duplicate
    got = collect_until(stream, lambda e: isinstance(e, OutputEvent))
    end = time.time() + 0.5
    while time.time() < end:  # anything else that comes soon after
        extra = stream.next_event(timeout=0.05)
        if extra is not None:
            got.append(extra)
    assert [line.text for e in got if isinstance(e, OutputEvent) for line in e.lines] == ["new session"]
    # after the re-attach, a reconnect reads the new session back from its start
    mock.state.broadcast({"type": "clients", "clients": []})
    collect_until(stream, lambda e: e.type == "clients")
    mock.state.drop_sockets()
    collect_until(stream, lambda e: isinstance(e, ConnectedEvent) and e.reconnect, timeout=5)
    collect_until(stream, lambda e: e.type == "clients", timeout=5)
    assert mock.state.requests_to("GET", "/api/v1/logs")[-1]["query"].get("after") == "0"
    stream.close()


def test_a_redirected_handshake_is_not_retried_forever(rove, mock):
    from rove import APIError

    mock.state.ws_refusals.append((308, b"", {"Location": "https://elsewhere.example/api/v1/events"}))
    stream = rove.events(reconnect_delay=0.01)
    with pytest.raises(APIError) as info:
        stream.next_event(timeout=5)
    assert info.value.status == 308 and stream.finished


def test_reconnect_backfills_output_even_before_the_first_line(rove, mock):
    """No line seen yet means no seq to page from: what was printed since the stream started is read back."""
    rove.clients.launch(sandbox=True)
    mock.state.add_line(1, "printed before the stream started")
    time.sleep(0.01)
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    time.sleep(0.01)
    with mock.state.lock:
        mock.state.drop_sockets()
        time.sleep(0.2)
        mock.state.add_line(1, "while away")
    got = collect_until(stream, lambda e: isinstance(e, OutputEvent) and e.backfilled, timeout=10)
    assert [line.text for line in got[-1].lines] == ["while away"]
    stream.close()


def test_a_repeat_count_going_up_never_moves_the_cursor_back(rove, mock):
    """A line whose repeat count grows comes again with its old seq and a new ts; seq numbers far below
    the cursor that way are no sign of a new session."""
    rove.clients.launch(sandbox=True)
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    tick = mock.state.add_line(1, "tick")
    with mock.state.lock:
        mock.state.seq += 20000  # other clients, and lines over the rate cap, use up seq numbers
    late = mock.state.add_line(1, "late")
    strip = lambda line: {k: v for k, v in line.items() if k != "client"}  # noqa: E731
    mock.state.broadcast({"type": "output", "client": 1, "lines": [strip(tick), strip(late)]})
    collect_until(stream, lambda e: isinstance(e, OutputEvent) and e.lines[-1].text == "late")
    mock.state.broadcast({"type": "output", "client": 1, "lines": [dict(strip(tick), ts=tick["ts"] + 5000, repeat=2)]})
    got = collect_until(stream, lambda e: isinstance(e, OutputEvent))
    assert got[-1].lines[0].text == "tick" and got[-1].lines[0].repeat == 2
    mock.state.drop_sockets()
    collect_until(stream, lambda e: isinstance(e, ConnectedEvent) and e.reconnect, timeout=5)
    collect_until(stream, lambda e: e.type == "clients", timeout=5)
    assert mock.state.requests_to("GET", "/api/v1/logs")[-1]["query"].get("after") == str(late["seq"])
    stream.close()


def test_another_sessions_snapshot_replaces_the_clients(rove, mock):
    """Client ids start at 1 again in a new session: its client 1 is not the old one, updated."""
    rove.clients.launch(sandbox=True)
    stream = rove.events(reconnect_delay=0.05)
    collect_until(stream, lambda e: e.type == "clients")
    # a relink: the socket follows the new session with a second snapshot (no session event)
    mock.state.broadcast({"type": "clients", "clients": [client_view(1, sandbox=False, state="starting", place=1818)]})
    got = collect_until(stream, lambda e: isinstance(e, ClientEvent) and e.change == "added")
    assert [(e.change, e.client.id, e.client.sandbox, e.resynced) for e in got if isinstance(e, ClientEvent)] == [
        ("removed", 1, True, True),
        ("added", 1, False, True),
    ]
    # the followed session ended, and a new one was linked: the same
    mock.state.broadcast({"type": "session", "state": "ended"})
    mock.state.broadcast({"type": "session", "state": "active"})
    mock.state.broadcast({"type": "clients", "clients": [client_view(1)]})
    got = collect_until(stream, lambda e: isinstance(e, ClientEvent) and e.change == "added")
    assert [(e.change, e.client.sandbox) for e in got if isinstance(e, ClientEvent)] == [("removed", False), ("added", True)]
    assert stream.known_clients[1].sandbox
    stream.close()
