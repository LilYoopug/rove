"""Checking and reading webhook deliveries.

Rove signs every delivery: ``x-rove-signature: v1=<hex>`` where ``<hex>`` is
``HMAC-SHA256(key = the secret's UTF-8 bytes, message = "<x-rove-timestamp>.<raw body>")``
in lower-case hex, and ``x-rove-timestamp`` is Unix seconds taken at each
attempt (a retry carries the same body and ``x-rove-delivery`` id, but a new
timestamp and signature). The server enforces no freshness itself; the SDK
refuses timestamps more than ``tolerance`` seconds (default 300) from now,
as the docs advise.

::

    from rove import verify_webhook, WebhookVerificationError

    try:
        delivery = verify_webhook(raw_body, request.headers, secret)
    except WebhookVerificationError:
        return 400
    if delivery.type == "job":
        print(delivery.job.id, [run.status for run in delivery.job.clients])
"""

from __future__ import annotations

import hashlib
import hmac
import json
import re
import time
from dataclasses import dataclass, field
from typing import Any, Dict, Optional, Union

from .errors import WebhookVerificationError
from .models import Client, Job, _d, _int, _str

__all__ = ["verify_webhook", "sign_webhook", "WebhookDelivery", "DEFAULT_TOLERANCE"]

DEFAULT_TOLERANCE = 300
SIGNATURE_HEADER = "x-rove-signature"
TIMESTAMP_HEADER = "x-rove-timestamp"
EVENT_HEADER = "x-rove-event"
DELIVERY_HEADER = "x-rove-delivery"
_DIGITS = re.compile(r"[0-9]{1,15}")


@dataclass(frozen=True)
class WebhookDelivery:
    """A verified delivery: ``{"id", "type", "created", "data"}``.

    ``type`` is ``client`` (``change`` and ``client`` set), ``job`` (``job``
    set) or ``ping`` (``webhook`` set, from ``POST /webhooks/:id/test``).
    ``id`` stays the same on retries: use it to skip duplicates."""

    id: str
    type: str
    created: int
    timestamp: int
    data: Dict[str, Any] = field(default_factory=dict, repr=False)
    raw: Dict[str, Any] = field(default_factory=dict, repr=False)
    change: Optional[str] = None
    client: Optional[Client] = None
    job: Optional[Job] = None
    webhook: Optional[str] = None


def sign_webhook(secret: Union[str, bytes], timestamp: Union[int, str], body: Union[bytes, str]) -> str:
    """The ``x-rove-signature`` value Rove sends for this body and timestamp (``v1=<hex>``)."""
    key = secret.encode("utf-8") if isinstance(secret, str) else bytes(secret)
    raw = body.encode("utf-8") if isinstance(body, str) else bytes(body)
    message = str(timestamp).encode("ascii") + b"." + raw
    return "v1=" + hmac.new(key, message, hashlib.sha256).hexdigest()


def _header(headers: Any, name: str) -> Optional[str]:
    if headers is None:
        return None
    getter = getattr(headers, "get", None)
    if getter is not None:
        for candidate in (name, name.title(), name.upper()):
            value = getter(candidate)
            if value is not None:
                return value if isinstance(value, str) else (value[0] if isinstance(value, (list, tuple)) and value else str(value))
    try:
        items = headers.items()
    except AttributeError:
        items = headers
    for key, value in items:
        if isinstance(key, bytes):
            key = key.decode("latin-1")
        if str(key).lower() == name:
            if isinstance(value, bytes):
                value = value.decode("latin-1")
            return value if isinstance(value, str) else str(value)
    return None


def verify_webhook(
    body: Union[bytes, bytearray, memoryview, str],
    headers: Any = None,
    secret: Union[str, bytes, None] = None,
    *,
    signature: Optional[str] = None,
    timestamp: Optional[Union[str, int]] = None,
    tolerance: Optional[float] = DEFAULT_TOLERANCE,
    now: Optional[float] = None,
) -> WebhookDelivery:
    """Check a delivery's signature over the **raw** body and return it parsed.

    ``headers`` is any mapping (case-insensitive lookups are tried) or list of
    pairs; or pass ``signature`` and ``timestamp`` yourself. The comparison is
    constant-time. ``tolerance`` seconds (default 300; None to skip) bounds how
    far the timestamp may be from ``now``. Raises
    :class:`~rove.errors.WebhookVerificationError` when anything is off.
    """
    if secret is None or (isinstance(secret, (str, bytes)) and not secret):
        raise WebhookVerificationError("no webhook secret given")
    if isinstance(body, str):
        raw = body.encode("utf-8")
    elif isinstance(body, (bytes, bytearray, memoryview)):
        raw = bytes(body)
    else:
        raise TypeError("body is the raw request body (bytes)")
    sig = signature if signature is not None else _header(headers, SIGNATURE_HEADER)
    ts = timestamp if timestamp is not None else _header(headers, TIMESTAMP_HEADER)
    if not sig:
        raise WebhookVerificationError("the delivery has no x-rove-signature header")
    if ts is None or str(ts).strip() == "":
        raise WebhookVerificationError("the delivery has no x-rove-timestamp header")
    ts_text = str(ts).strip()
    if not _DIGITS.fullmatch(ts_text):
        raise WebhookVerificationError("x-rove-timestamp isn't a number of seconds")
    if tolerance is not None:
        current = time.time() if now is None else now
        if abs(current - int(ts_text)) > tolerance:
            raise WebhookVerificationError(f"x-rove-timestamp is more than {tolerance:g} s away from now (replayed or a wrong clock)")
    expected = sign_webhook(secret, ts_text, raw)
    given = sig.strip()
    # Several schemes may come comma-separated one day ("v1=..., v2=..."): accept any v1 match.
    candidates = [part.strip() for part in given.split(",")] if "," in given else [given]
    if not any(hmac.compare_digest(c.encode("utf-8", "replace"), expected.encode("ascii")) for c in candidates):
        raise WebhookVerificationError("the signature doesn't match (wrong secret, or the body was changed)")
    try:
        payload = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        raise WebhookVerificationError("the signed body isn't JSON") from None
    if not isinstance(payload, dict):
        raise WebhookVerificationError("the signed body isn't a JSON object")
    kind = _str(payload.get("type"))
    header_kind = _header(headers, EVENT_HEADER) if headers is not None else None
    if header_kind and kind and header_kind != kind:
        raise WebhookVerificationError("x-rove-event doesn't match the body's type")
    delivery_header = _header(headers, DELIVERY_HEADER) if headers is not None else None
    if delivery_header and payload.get("id") and delivery_header != payload.get("id"):
        raise WebhookVerificationError("x-rove-delivery doesn't match the body's id")
    data = _d(payload.get("data"))
    client = data.get("client")
    job = data.get("job")
    return WebhookDelivery(
        id=_str(payload.get("id")),
        type=kind,
        created=_int(payload.get("created")),
        timestamp=int(ts_text),
        data=data,
        raw=payload,
        change=data.get("change") if isinstance(data.get("change"), str) else None,
        client=Client.from_dict(client) if isinstance(client, dict) else None,
        job=Job.from_dict(job) if isinstance(job, dict) else None,
        webhook=data.get("webhook") if isinstance(data.get("webhook"), str) else None,
    )

