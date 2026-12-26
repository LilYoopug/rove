"""Typed events of the event stream (``GET /api/v1/events``).

The server sends one JSON object per WebSocket text frame, each with
``type`` and ``at`` (ms). :func:`parse_event` turns one into the matching
class below; unknown types become :class:`UnknownEvent` so a newer server
never breaks an older SDK.

The SDK adds two events of its own (never sent by the server):
:class:`ConnectedEvent` after every successful handshake and
:class:`DisconnectedEvent` when a connection ends. Events the SDK rebuilt
after a reconnect (there is no server-side resume) carry ``resynced=True``
(client changes worked out from the fresh snapshot) or ``backfilled=True``
(output read back from ``GET /logs``).
"""

from __future__ import annotations

import time
from dataclasses import dataclass, field
from typing import Any, Dict, List, Mapping, Optional, Tuple, Union

from .models import Batch, Client, Job, Key, LogLine, _d, _int, _l, _opt_int, _str

__all__ = [
    "Event",
    "HelloEvent",
    "SessionEvent",
    "ClientsEvent",
    "ClientEvent",
    "OutputEvent",
    "JobEvent",
    "BatchEvent",
    "GapEvent",
    "PongEvent",
    "ClosingEvent",
    "UnknownEvent",
    "ConnectedEvent",
    "DisconnectedEvent",
    "AnyEvent",
    "parse_event",
    "EVENT_KINDS",
    "SERVER_EVENT_TYPES",
]

#: The ``kinds`` the stream can be filtered to.
EVENT_KINDS = ("client", "output", "job", "batch")

#: Every ``type`` the server sends.
SERVER_EVENT_TYPES = ("hello", "session", "clients", "client", "output", "job", "batch", "gap", "pong", "closing")


@dataclass(frozen=True)
class Event:
    """Base of every event: ``type``, ``at`` (ms, when the server sent it) and the raw JSON."""

    type: str = ""
    at: int = 0
    raw: Dict[str, Any] = field(default_factory=dict, repr=False, compare=False)


@dataclass(frozen=True)
class HelloEvent(Event):
    """First message on every connection: the key, the kinds and clients it follows."""

    key: Key = field(default_factory=Key)
    kinds: List[str] = field(default_factory=list)
    clients: Optional[List[int]] = None


@dataclass(frozen=True)
class SessionEvent(Event):
    """The session attach state changed: ``active``, ``ended`` or ``not_linked``.

    The socket stays open: when a new session is linked (play.rove.wtf opened
    again), it follows it with a fresh ``clients`` snapshot."""

    state: str = ""


@dataclass(frozen=True)
class ClientsEvent(Event):
    """A snapshot of every client (on each attach, also after a reconnect)."""

    clients: List[Client] = field(default_factory=list)


@dataclass(frozen=True)
class ClientEvent(Event):
    """A client changed: ``added``, ``updated``, ``ended`` or ``removed``
    (``removed`` carries the last known state). ``resynced``: worked out by
    the SDK from the snapshot after a reconnect."""

    change: str = ""
    client: Client = field(default_factory=Client)
    resynced: bool = False


@dataclass(frozen=True)
class OutputEvent(Event):
    """What a client printed (batched every 250 ms; ``dropped`` lines beyond
    500 in one batch). Lines can come again with the same ``seq`` and a higher
    ``repeat``: upsert by ``seq``. ``backfilled``: read from ``GET /logs``
    after a reconnect."""

    client: int = 0
    lines: List[LogLine] = field(default_factory=list)
    dropped: int = 0
    backfilled: bool = False


@dataclass(frozen=True)
class JobEvent(Event):
    """A run through ``/execute`` (any of your keys) finished."""

    job: Job = field(default_factory=Job)


@dataclass(frozen=True)
class BatchEvent(Event):
    """Launch progress; the last one of a launch has ``batch.done``."""

    batch: Batch = field(default_factory=Batch)


@dataclass(frozen=True)
class GapEvent(Event):
    """Events were dropped because the socket fell behind."""


@dataclass(frozen=True)
class PongEvent(Event):
    """The answer to a ``{"type": "ping"}`` you sent (the SDK's own keepalive pongs aren't shown)."""


@dataclass(frozen=True)
class ClosingEvent(Event):
    """The server is about to close the socket (``reason == "revoked"``: the key was revoked)."""

    reason: str = ""


@dataclass(frozen=True)
class UnknownEvent(Event):
    """An event type this SDK doesn't know yet (see ``raw``)."""


@dataclass(frozen=True)
class ConnectedEvent(Event):
    """SDK event: a connection is up. ``reconnect`` is False for the first one;
    ``attempt`` counts reconnects since the last stable connection."""

    reconnect: bool = False
    attempt: int = 0


@dataclass(frozen=True)
class DisconnectedEvent(Event):
    """SDK event: a connection ended. ``code`` is the WebSocket close code
    (1005 when the server closed without one, which is how Rove closes;
    1006 when the connection dropped), ``error`` what went wrong, if
    anything, and ``will_reconnect`` / ``delay`` what happens next."""

    code: Optional[int] = None
    reason: str = ""
    error: Optional[str] = None
    will_reconnect: bool = False
    delay: Optional[float] = None


AnyEvent = Union[
    HelloEvent,
    SessionEvent,
    ClientsEvent,
    ClientEvent,
    OutputEvent,
    JobEvent,
    BatchEvent,
    GapEvent,
    PongEvent,
    ClosingEvent,
    UnknownEvent,
    ConnectedEvent,
    DisconnectedEvent,
]


def now_ms() -> int:
    return int(time.time() * 1000)


def parse_event(data: Mapping[str, Any]) -> Event:
    """One server message (decoded JSON) -> its typed event."""
    d = _d(data)
    kind = _str(d.get("type"))
    at = _int(d.get("at"))
    raw = dict(d)
    if kind == "hello":
        clients = d.get("clients")
        return HelloEvent(
            type=kind,
            at=at,
            raw=raw,
            key=Key.from_dict(d.get("key")),
            kinds=[k for k in _l(d.get("kinds")) if isinstance(k, str)],
            clients=[c for c in clients if isinstance(c, int) and not isinstance(c, bool)] if isinstance(clients, list) else None,
        )
    if kind == "session":
        return SessionEvent(type=kind, at=at, raw=raw, state=_str(d.get("state")))
    if kind == "clients":
        return ClientsEvent(type=kind, at=at, raw=raw, clients=[Client.from_dict(c) for c in _l(d.get("clients")) if isinstance(c, dict)])
    if kind == "client":
        return ClientEvent(type=kind, at=at, raw=raw, change=_str(d.get("change")), client=Client.from_dict(d.get("client")))
    if kind == "output":
        return OutputEvent(
            type=kind,
            at=at,
            raw=raw,
            client=_int(d.get("client")),
            lines=[LogLine.from_dict(x) for x in _l(d.get("lines")) if isinstance(x, dict)],
            dropped=_opt_int(d.get("dropped")) or 0,
        )
    if kind == "job":
        return JobEvent(type=kind, at=at, raw=raw, job=Job.from_dict(d.get("job")))
    if kind == "batch":
        return BatchEvent(type=kind, at=at, raw=raw, batch=Batch.from_dict(d.get("batch")))
    if kind == "gap":
        return GapEvent(type=kind, at=at, raw=raw)
    if kind == "pong":
        return PongEvent(type=kind, at=at, raw=raw)
    if kind == "closing":
        return ClosingEvent(type=kind, at=at, raw=raw, reason=_str(d.get("reason")))
    return UnknownEvent(type=kind, at=at, raw=raw)


def _signature(client: Client) -> Tuple[Any, ...]:
    """The fields whose change makes the server send a ``client`` event."""
    account = client.account
    return (
        client.state,
        client.status,
        client.phase,
        client.luau_ready,
        client.game.place_id,
        client.game.job_id,
        client.ended_at,
        client.rejoin_at,
        account.user_name if account else None,
        client.end_reason,
    )


def diff_clients(before: Mapping[int, Client], after: List[Client], at: int, *, replaced: bool = False) -> List[ClientEvent]:
    """The ``client`` events that turn ``before`` into ``after`` (a reconnect's snapshot).

    ``replaced``: ``after`` is another session's (ids start at 1 again there), so every old
    client is ``removed`` and every new one ``added``, even where the ids are the same."""
    out: List[ClientEvent] = []
    if replaced:
        for gone in before.values():
            out.append(ClientEvent(type="client", at=at, raw={"type": "client", "change": "removed", "client": gone.raw, "at": at}, change="removed", client=gone, resynced=True))
        for client in after:
            out.append(ClientEvent(type="client", at=at, raw={"type": "client", "change": "added", "client": client.raw, "at": at}, change="added", client=client, resynced=True))
        return out
    now = {c.id: c for c in after}
    for client in after:
        old = before.get(client.id)
        if old is None:
            change = "added"
        elif _signature(old) != _signature(client):
            change = "ended" if old.ended_at is None and client.ended_at is not None else "updated"
        else:
            continue
        out.append(ClientEvent(type="client", at=at, raw={"type": "client", "change": change, "client": client.raw, "at": at}, change=change, client=client, resynced=True))
    for ident, old in before.items():
        if ident not in now:
            out.append(ClientEvent(type="client", at=at, raw={"type": "client", "change": "removed", "client": old.raw, "at": at}, change="removed", client=old, resynced=True))
    return out


__all__ += ["diff_clients", "now_ms"]
