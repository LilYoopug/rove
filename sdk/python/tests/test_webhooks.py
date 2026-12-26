"""verify_webhook against vectors computed independently (openssl dgst -sha256 -hmac)."""

import json

import pytest

from rove import WebhookVerificationError, sign_webhook, verify_webhook

BODY = b'{"id":"dl_0123456789abcdef","type":"ping","created":1765011023112,"data":{"webhook":"wh_0123456789a"}}'
TS = "1765011023"
# printf '%s' "1765011023.<BODY>" | openssl dgst -sha256 -hmac '<secret>'
VECTORS = [
    ("test-secret-0123456789", "057a0b99ea53e9b1bdb166936fd0a0d9bcab8025f36fd0d53c27a579aa2ef298"),
    ("whsec_6c1f0a9e2b7d4c556c1f0a9e2b7d4c556c1f0a9e2b7d4c55", "dd6bd5c0573965c8c00948fcea0b9d417a695af5ebe892252d26d801da4f7740"),
]


@pytest.mark.parametrize("secret, digest", VECTORS)
def test_sign_matches_openssl(secret, digest):
    assert sign_webhook(secret, TS, BODY) == "v1=" + digest
    assert sign_webhook(secret.encode(), int(TS), BODY.decode()) == "v1=" + digest


def test_sign_utf8_secret_and_empty_body():
    # printf '%s' '1700000000.' | openssl dgst -sha256 -hmac 'ünïcødé-secret-16+'
    assert sign_webhook("ünïcødé-secret-16+", 1700000000, b"") == "v1=4371ca7e822aadcc8eb53c2f0ead06d93a7fc2d2d1143bc79989f24bfccb5c10"


def headers_for(secret, ts=TS, body=BODY, **extra):
    h = {"x-rove-signature": sign_webhook(secret, ts, body), "x-rove-timestamp": ts, "x-rove-event": "ping", "x-rove-delivery": "dl_0123456789abcdef"}
    h.update(extra)
    return h


@pytest.mark.parametrize("secret, digest", VECTORS)
def test_verify_ok(secret, digest):
    d = verify_webhook(BODY, headers_for(secret), secret, now=int(TS) + 10)
    assert d.id == "dl_0123456789abcdef" and d.type == "ping" and d.webhook == "wh_0123456789a" and d.timestamp == int(TS)
    assert d.created == 1765011023112


def test_verify_header_shapes():
    secret = VECTORS[0][0]
    good = headers_for(secret)
    titled = {k.title(): v for k, v in good.items()}
    upper = {k.upper(): v for k, v in good.items()}
    pairs = [(k.encode(), v.encode()) for k, v in good.items()]
    for h in (good, titled, upper, pairs, list(good.items())):
        assert verify_webhook(BODY, h, secret, now=int(TS)).type == "ping"
    # explicit values, no headers
    assert verify_webhook(BODY, None, secret, signature=good["x-rove-signature"], timestamp=TS, now=int(TS)).id


def test_verify_email_message_headers():
    from email.message import Message

    secret = VECTORS[0][0]
    m = Message()
    for k, v in headers_for(secret).items():
        m[k] = v
    assert verify_webhook(BODY, m, secret, now=int(TS)).type == "ping"


def test_rejections():
    secret = VECTORS[0][0]
    now = int(TS)
    with pytest.raises(WebhookVerificationError, match="doesn't match"):
        verify_webhook(BODY, headers_for(secret), "another-secret-of-16", now=now)
    with pytest.raises(WebhookVerificationError, match="doesn't match"):
        verify_webhook(BODY.replace(b"ping", b"pong"), headers_for(secret), secret, now=now)
    with pytest.raises(WebhookVerificationError, match="away from now"):
        verify_webhook(BODY, headers_for(secret), secret, now=now + 301)
    with pytest.raises(WebhookVerificationError, match="away from now"):
        verify_webhook(BODY, headers_for(secret), secret, now=now - 301)
    assert verify_webhook(BODY, headers_for(secret), secret, now=now + 10_000, tolerance=None).id
    with pytest.raises(WebhookVerificationError, match="no x-rove-signature"):
        verify_webhook(BODY, {"x-rove-timestamp": TS}, secret, now=now)
    with pytest.raises(WebhookVerificationError, match="no x-rove-timestamp"):
        verify_webhook(BODY, {"x-rove-signature": "v1=00"}, secret, now=now)
    with pytest.raises(WebhookVerificationError, match="isn't a number"):
        verify_webhook(BODY, dict(headers_for(secret), **{"x-rove-timestamp": "12a"}), secret, now=now)
    for odd in ("\u0661\u0667\u0666\u0665", "\u00b2", "-5", "1.5", " "):  # digits only, ASCII only
        with pytest.raises(WebhookVerificationError):
            verify_webhook(BODY, dict(headers_for(secret), **{"x-rove-timestamp": odd}), secret, now=now, tolerance=None)
    with pytest.raises(WebhookVerificationError, match="no webhook secret"):
        verify_webhook(BODY, headers_for(secret), "")
    with pytest.raises(WebhookVerificationError, match="x-rove-event"):
        verify_webhook(BODY, headers_for(secret, **{"x-rove-event": "job"}), secret, now=now)
    with pytest.raises(WebhookVerificationError, match="x-rove-delivery"):
        verify_webhook(BODY, headers_for(secret, **{"x-rove-delivery": "dl_ffffffffffffffff"}), secret, now=now)
    with pytest.raises(WebhookVerificationError, match="isn't JSON"):
        verify_webhook(b"not json", {"x-rove-signature": sign_webhook(secret, TS, b"not json"), "x-rove-timestamp": TS}, secret, now=now)
    # a signature without the v1= prefix, or upper-case hex, isn't what Rove sends
    sig = headers_for(secret)["x-rove-signature"]
    with pytest.raises(WebhookVerificationError):
        verify_webhook(BODY, dict(headers_for(secret), **{"x-rove-signature": sig[3:]}), secret, now=now)
    with pytest.raises(WebhookVerificationError):
        verify_webhook(BODY, dict(headers_for(secret), **{"x-rove-signature": "v1=" + sig[3:].upper()}), secret, now=now)


def test_several_signatures_one_valid():
    secret = VECTORS[0][0]
    good = headers_for(secret)["x-rove-signature"]
    h = headers_for(secret, **{"x-rove-signature": f"v1=deadbeef, {good}"})
    assert verify_webhook(BODY, h, secret, now=int(TS)).id


def test_client_and_job_deliveries_are_typed():
    secret = "0123456789abcdef"
    client = {"id": 3, "state": "ready", "status": "in game", "game": {"place_id": 1818, "job_id": None, "name": None, "private": False}}
    body = json.dumps({"id": "dl_1", "type": "client", "created": 1, "data": {"change": "updated", "client": client}}).encode()
    h = {"x-rove-signature": sign_webhook(secret, 100, body), "x-rove-timestamp": "100", "x-rove-event": "client"}
    d = verify_webhook(body, h, secret, now=100)
    assert d.change == "updated" and d.client.id == 3 and d.client.game.place_id == 1818
    job = {"job": "job_0123456789abcdef", "state": "done", "created": 1, "finished": 2, "clients": [{"client": 3, "status": "ok", "values": [{"type": "number", "value": "42"}], "error": None, "output": [], "output_truncated": False}]}
    body = json.dumps({"id": "dl_2", "type": "job", "created": 1, "data": {"job": job}}).encode()
    h = {"x-rove-signature": sign_webhook(secret, 100, body), "x-rove-timestamp": "100"}
    d = verify_webhook(body, h, secret, now=100)
    assert d.job.id == "job_0123456789abcdef" and d.job.clients[0].value == 42
