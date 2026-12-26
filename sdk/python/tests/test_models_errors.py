import json
import math

import pytest

from rove import (
    APIError,
    AuthenticationError,
    BadRequestError,
    ConflictError,
    JobError,
    NotFoundError,
    NotLinkedError,
    PayloadTooLargeError,
    PermissionDeniedError,
    RateLimitError,
    RejectedError,
    RoveError,
    ServerError,
    SessionEndedError,
    SessionError,
)
from rove.errors import error_from_response
from rove.events import ClientEvent, OutputEvent, UnknownEvent, diff_clients, parse_event
from rove.models import Account, Client, Job, LaunchOptions, LogLine, LogPage, ReturnValue, Status, WebhookList, client_id_of


def err(status, code=None, message="m", headers=None, raw=None, retry_after=None):
    if raw is None:
        body = {"error": {"code": code, "message": message}}
        if retry_after is not None:
            body["error"]["retry_after"] = retry_after
        raw = json.dumps(body).encode()
    return error_from_response(status, headers or {}, raw, method="GET", url="http://x/api/v1/y")


@pytest.mark.parametrize(
    "status, code, cls",
    [
        (400, "bad_request", BadRequestError),
        (401, "unauthorized", AuthenticationError),
        (403, "missing_scope", PermissionDeniedError),
        (404, "client_not_found", NotFoundError),
        (404, "job_not_found", NotFoundError),
        (409, "no_clients", ConflictError),
        (409, "client_running", ConflictError),
        (409, "limit_reached", ConflictError),
        (409, "not_linked", NotLinkedError),
        (409, "session_ended", SessionEndedError),
        (413, "too_large", PayloadTooLargeError),
        (422, "rejected", RejectedError),
        (429, "rate_limited", RateLimitError),
        (500, "internal", ServerError),
        (501, "not_available", ServerError),
        (503, "disabled", ServerError),
        (418, "teapot", APIError),
    ],
)
def test_error_classes(status, code, cls):
    e = err(status, code, "words")
    assert type(e) is cls and e.status == status and e.code == code and e.message == "words"
    assert isinstance(e, APIError) and isinstance(e, RoveError)
    assert str(e) == f"{status} {code}: words"
    assert e.method == "GET" and e.url == "http://x/api/v1/y"


def test_session_errors_share_a_parent():
    assert isinstance(err(409, "not_linked"), SessionError)
    assert isinstance(err(409, "session_ended"), SessionError)
    assert not isinstance(err(409, "no_clients"), SessionError)


def test_retry_after_from_header_or_body():
    assert err(429, "rate_limited", headers={"retry-after": "7"}, retry_after=3).retry_after == 7
    assert err(429, "rate_limited", retry_after=3).retry_after == 3
    assert err(429, "rate_limited").retry_after is None
    assert err(429, "rate_limited", headers={"retry-after": "Wed, 21 Oct 2015 07:28:00 GMT"}).retry_after is None


def test_scope_and_request_id():
    e = err(403, "missing_scope", 'This key doesn\'t have the "execute" scope. Make a key...', headers={"x-request-id": "abc"})
    assert e.scope == "execute" and e.request_id == "abc" and "(request id abc)" in str(e)


def test_non_json_errors():
    e = error_from_response(405, {"allow": "GET,HEAD,POST"}, b"")
    assert type(e) is APIError and e.status == 405 and "GET,HEAD,POST" in e.message and e.code is None
    e = error_from_response(404, {}, b"")
    assert type(e) is NotFoundError and e.message == "Not Found"
    e = error_from_response(413, {"content-type": "text/plain"}, b"length limit exceeded")
    assert type(e) is PayloadTooLargeError and e.message == "length limit exceeded"
    e = error_from_response(400, {}, b"Failed to deserialize query string")
    assert type(e) is BadRequestError and e.body == "Failed to deserialize query string"
    e = error_from_response(502, {}, b"<html>bad gateway</html>")
    assert type(e) is ServerError


def test_models_parse_full_and_partial():
    status = Status.from_dict({
        "key": {"id": "0123456789ab", "name": "k", "scopes": ["read", "execute"], "created": 5, "hint": "rove_0123456789ab_…"},
        "user": {"discord_id": "1", "name": "me"},
        "session": {"linked": False, "active": False},
        "server": {"clients": 2, "max_clients": 20},
    })
    assert status.key.has("execute") and not status.key.has("control")
    assert status.session.linked is False and status.session.clients is None
    assert status.server.max_clients == 20
    c = Client.from_dict({"id": 3, "state": "ready", "status": "leaving", "ended_at": None, "account": None, "game": {"place_id": 1818}, "cpu_percent": 3, "ping_ms": 41})
    assert c.running and c.ready and c.leaving and not c.ended and c.account is None and c.game.place_id == 1818
    assert c.cpu_percent == 3.0 and c.ping_ms == 41.0
    assert Client.from_dict({}).id == 0  # tolerant of missing fields
    assert c.to_dict()["status"] == "leaving"
    assert Client.from_dict({"state": "failed", "ended_at": 1}).ended


def test_return_values():
    cases = [("number", "42", 42), ("number", "-3", -3), ("number", "1.5", 1.5), ("number", "1e+20", 1e20), ("number", "inf", math.inf),
             ("number", "-inf", -math.inf), ("boolean", "true", True), ("boolean", "false", False), ("nil", "nil", None),
             ("string", "two words %", "two words %"), ("Vector3", "1, 2, 3", "1, 2, 3"), ("table", "table: 0x1", "table: 0x1")]
    for t, v, want in cases:
        assert ReturnValue(type=t, value=v).to_python() == want
    assert math.isnan(ReturnValue(type="number", value="nan").to_python())


def test_job_helpers():
    job = Job.from_dict({"job": "job_1", "state": "done", "created": 1, "finished": 2, "clients": [
        {"client": 1, "status": "ok", "values": [{"type": "number", "value": "7"}], "output": [{"seq": 1, "ts": 2, "level": "print", "text": "hi", "repeat": 3}]},
        {"client": 2, "status": "error", "error": "script:1: boom"},
        {"client": 3, "status": "not_running"},
    ]})
    assert job.id == "job_1" and job.done and not job.ok
    assert job.run_for(1).value == 7 and job.run_for(1).output[0].repeat == 3 and job.run_for(1).text == "hi"
    assert [r.client for r in job.failures] == [2, 3]
    assert job.run_for(9) is None
    with pytest.raises(JobError) as info:
        job.raise_for_errors()
    assert [r.client for r in info.value.failures] == [2, 3] and "script:1: boom" in str(info.value)
    running = Job.from_dict({"job": "job_2", "state": "running", "clients": [{"client": 1, "status": "queued"}]})
    assert not running.done and not running.clients[0].finished


def test_account_matching_rules():
    a = Account.from_dict({"id": "a" * 32, "label": "Main", "user_id": 42, "user_name": "builder_ana", "display_name": "Ana", "alias": "Main", "status": "valid"})
    for name in ("Main", "main", "  MAIN ", "@builder_ana", "ana", 42, "42", "a" * 32):
        assert a.matches(name), name
    for name in ("", "@", "Mai", "43", "builder"):
        assert not a.matches(name), name


def test_log_page_and_webhook_list():
    page = LogPage.from_dict({"lines": [{"seq": 5, "client": 1, "ts": 0, "level": "print", "text": "x"}], "next": 5, "more": True})
    assert len(page) == 1 and page.next == 5 and page.more is True and not page.search
    search = LogPage.from_dict({"lines": [], "more": None, "search": True})
    assert search.more is None and search.next is None and search.search
    hooks = WebhookList.from_dict({"webhooks": [{"id": "wh_1", "url": "https://x", "events": ["job"], "clients": [1], "last_delivery": {"at": 1, "ok": False, "status": None, "error": "Couldn't connect"}}], "max": 5})
    assert len(hooks) == 1 and hooks[0].last_delivery.error == "Couldn't connect" and hooks.get("wh_1").clients == [1] and hooks.get("nope") is None


def test_launch_options_and_client_ids():
    assert LaunchOptions(minutes=5, physics=False).to_dict() == {"minutes": 5, "physics": False}
    assert client_id_of(3) == 3 and client_id_of(Client.from_dict({"id": 4})) == 4 and client_id_of("5") == 5
    for bad in (True, -1, "x", 1.5, None):
        with pytest.raises((TypeError, ValueError)):
            client_id_of(bad)


def test_events_parse_and_diff():
    e = parse_event({"type": "output", "client": 2, "lines": [{"seq": 1, "ts": 1, "level": "warn", "text": "w"}], "dropped": 502, "at": 9})
    assert isinstance(e, OutputEvent) and e.client == 2 and e.dropped == 502 and e.lines[0].level == "warn" and e.at == 9
    assert isinstance(parse_event({"type": "brand_new", "at": 1}), UnknownEvent)
    a = Client.from_dict({"id": 1, "state": "ready", "status": "in game", "ended_at": None})
    b = Client.from_dict({"id": 2, "state": "starting", "status": "joining", "ended_at": None})
    a_ended = Client.from_dict({"id": 1, "state": "ended", "status": "ended", "ended_at": 5})
    b_moved = Client.from_dict({"id": 2, "state": "ready", "status": "in game", "ended_at": None})
    c = Client.from_dict({"id": 3, "state": "starting", "ended_at": None})
    changes = diff_clients({1: a, 2: b, 3: c}, [a_ended, b_moved, Client.from_dict({"id": 4})], at=1)
    assert [(e.change, e.client.id) for e in changes] == [("ended", 1), ("updated", 2), ("added", 4), ("removed", 3)]
    assert all(isinstance(e, ClientEvent) and e.resynced for e in changes)
    assert diff_clients({1: a}, [a], at=1) == []
    assert LogLine.from_dict({"seq": 1, "repeat": 0}).repeat == 1
