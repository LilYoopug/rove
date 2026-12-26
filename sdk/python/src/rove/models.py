"""Typed objects for everything the Rove API answers.

Each model is a frozen dataclass made from the API's JSON with ``from_dict``;
``raw`` keeps the JSON it was made from (so fields a newer server adds are not
lost) and ``to_dict()`` returns it. Times are milliseconds since the Unix
epoch, as the API sends them; ``*_datetime`` helpers turn them into
:class:`datetime.datetime` objects in UTC.
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Dict, Iterator, List, Literal, Optional, Sequence, Union

__all__ = [
    "Model",
    "ApiIndex",
    "Key",
    "User",
    "SessionInfo",
    "ServerInfo",
    "Status",
    "ClientAccount",
    "Game",
    "Client",
    "LaunchOptions",
    "LaunchResult",
    "RejoinResult",
    "Account",
    "LogLine",
    "LogPage",
    "ReturnValue",
    "ClientRun",
    "Job",
    "LastDelivery",
    "Webhook",
    "WebhookList",
    "WebhookTestResult",
    "Batch",
    "ClientState",
    "RunStatus",
    "JobState",
    "ClientChange",
    "ms_to_datetime",
]

ClientState = Literal["starting", "ready", "rejoining", "ended", "failed"]
RunStatus = Literal["queued", "running", "ok", "error", "not_running", "busy", "failed", "ended", "timeout", "session_ended"]
JobState = Literal["running", "done"]
ClientChange = Literal["added", "updated", "ended", "removed"]

#: Run statuses that mean the client hasn't answered yet.
PENDING_RUN_STATUSES = frozenset({"queued", "running"})


def ms_to_datetime(ms: Optional[int]) -> Optional[datetime]:
    """Milliseconds since the epoch -> an aware UTC datetime (None stays None)."""
    if ms is None:
        return None
    return datetime.fromtimestamp(ms / 1000.0, tz=timezone.utc)


def _d(value: Any) -> Dict[str, Any]:
    return value if isinstance(value, dict) else {}


def _l(value: Any) -> List[Any]:
    return value if isinstance(value, list) else []


def _int(value: Any, default: int = 0) -> int:
    if isinstance(value, bool):
        return default
    if isinstance(value, int):
        return value
    if isinstance(value, float) and math.isfinite(value):
        return int(value)
    return default


def _opt_int(value: Any) -> Optional[int]:
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and math.isfinite(value):
        return int(value)
    return None


def _float(value: Any, default: float = 0.0) -> float:
    if isinstance(value, bool):
        return default
    if isinstance(value, (int, float)):
        return float(value)
    return default


def _opt_float(value: Any) -> Optional[float]:
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, (int, float)):
        return float(value)
    return None


def _str(value: Any, default: str = "") -> str:
    return value if isinstance(value, str) else default


def _opt_str(value: Any) -> Optional[str]:
    return value if isinstance(value, str) else None


def _bool(value: Any, default: bool = False) -> bool:
    return value if isinstance(value, bool) else default


@dataclass(frozen=True)
class Model:
    """Base of every model: ``raw`` is the JSON object it came from."""

    raw: Dict[str, Any] = field(default_factory=dict, repr=False, compare=False)

    def to_dict(self) -> Dict[str, Any]:
        """The JSON object this model was made from."""
        return dict(self.raw)


@dataclass(frozen=True)
class ApiIndex(Model):
    """``GET /api/v1``: the API's name, version and docs link."""

    name: str = ""
    version: int = 0
    docs: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "ApiIndex":
        d = _d(d)
        return cls(raw=dict(d), name=_str(d.get("name")), version=_int(d.get("version")), docs=_str(d.get("docs")))


@dataclass(frozen=True)
class Key(Model):
    """An API key's public side (never the secret)."""

    id: str = ""
    name: str = ""
    scopes: List[str] = field(default_factory=list)
    created: int = 0
    hint: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "Key":
        d = _d(d)
        return cls(
            raw=dict(d),
            id=_str(d.get("id")),
            name=_str(d.get("name")),
            scopes=[s for s in _l(d.get("scopes")) if isinstance(s, str)],
            created=_int(d.get("created")),
            hint=_str(d.get("hint")),
        )

    def has(self, scope: str) -> bool:
        """Whether the key has ``scope`` (``read``, ``control``, ``execute``, ``accounts``)."""
        return scope in self.scopes


@dataclass(frozen=True)
class User(Model):
    """The Discord account a key belongs to."""

    discord_id: str = ""
    name: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "User":
        d = _d(d)
        return cls(raw=dict(d), discord_id=_str(d.get("discord_id")), name=_str(d.get("name")))


@dataclass(frozen=True)
class SessionInfo(Model):
    """The Rove session the key acts on. Only ``linked`` and ``active`` are
    there when it isn't reachable (``{"linked": false, "active": false}``)."""

    linked: bool = False
    active: bool = False
    clients: Optional[int] = None
    running: Optional[int] = None
    max_clients: Optional[int] = None
    idle_minutes: Optional[int] = None

    @classmethod
    def from_dict(cls, d: Any) -> "SessionInfo":
        d = _d(d)
        return cls(
            raw=dict(d),
            linked=_bool(d.get("linked")),
            active=_bool(d.get("active")),
            clients=_opt_int(d.get("clients")),
            running=_opt_int(d.get("running")),
            max_clients=_opt_int(d.get("max_clients")),
            idle_minutes=_opt_int(d.get("idle_minutes")),
        )


@dataclass(frozen=True)
class ServerInfo(Model):
    """Load of the server process that answered (not the whole machine, nor both machines)."""

    clients: int = 0
    max_clients: int = 0

    @classmethod
    def from_dict(cls, d: Any) -> "ServerInfo":
        d = _d(d)
        return cls(raw=dict(d), clients=_int(d.get("clients")), max_clients=_int(d.get("max_clients")))


@dataclass(frozen=True)
class Status(Model):
    """``GET /status``: the key, its owner, their session and the server's load."""

    key: Key = field(default_factory=Key)
    user: User = field(default_factory=User)
    session: SessionInfo = field(default_factory=SessionInfo)
    server: ServerInfo = field(default_factory=ServerInfo)

    @classmethod
    def from_dict(cls, d: Any) -> "Status":
        d = _d(d)
        return cls(
            raw=dict(d),
            key=Key.from_dict(d.get("key")),
            user=User.from_dict(d.get("user")),
            session=SessionInfo.from_dict(d.get("session")),
            server=ServerInfo.from_dict(d.get("server")),
        )


@dataclass(frozen=True)
class ClientAccount(Model):
    """The account a client plays on (fields are null until Rove knows them)."""

    id: Optional[str] = None
    user_id: Optional[int] = None
    user_name: Optional[str] = None
    display_name: Optional[str] = None

    @classmethod
    def from_dict(cls, d: Any) -> "ClientAccount":
        d = _d(d)
        return cls(
            raw=dict(d),
            id=_opt_str(d.get("id")),
            user_id=_opt_int(d.get("user_id")),
            user_name=_opt_str(d.get("user_name")),
            display_name=_opt_str(d.get("display_name")),
        )


@dataclass(frozen=True)
class Game(Model):
    """Where a client is. ``name`` is null for clients launched through the API."""

    place_id: Optional[int] = None
    job_id: Optional[str] = None
    name: Optional[str] = None
    private: bool = False

    @classmethod
    def from_dict(cls, d: Any) -> "Game":
        d = _d(d)
        return cls(
            raw=dict(d),
            place_id=_opt_int(d.get("place_id")),
            job_id=_opt_str(d.get("job_id")),
            name=_opt_str(d.get("name")),
            private=_bool(d.get("private")),
        )


@dataclass(frozen=True)
class Client(Model):
    """One Rove client in your session.

    ``state`` is the short version (``starting``, ``ready``, ``rejoining``,
    ``ended``, ``failed``); ``status`` the longer one (``joining``, ``in
    game``, ``leaving``, ``sandbox``...). A client being stopped keeps its
    state (``ready`` or ``starting``) with ``status == "leaving"`` until its
    process exits (about 6 s).
    """

    id: int = 0
    label: Optional[str] = None
    sandbox: bool = False
    state: str = "starting"
    status: str = ""
    phase: str = ""
    luau_ready: bool = False
    account: Optional[ClientAccount] = None
    game: Game = field(default_factory=Game)
    started_at: int = 0
    connected_at: Optional[int] = None
    ended_at: Optional[int] = None
    end_reason: Optional[str] = None
    rejoin_at: Optional[int] = None
    memory_bytes: int = 0
    cpu_percent: float = 0.0
    ping_ms: Optional[float] = None

    @classmethod
    def from_dict(cls, d: Any) -> "Client":
        d = _d(d)
        account = d.get("account")
        return cls(
            raw=dict(d),
            id=_int(d.get("id")),
            label=_opt_str(d.get("label")),
            sandbox=_bool(d.get("sandbox")),
            state=_str(d.get("state"), "starting"),
            status=_str(d.get("status")),
            phase=_str(d.get("phase")),
            luau_ready=_bool(d.get("luau_ready")),
            account=ClientAccount.from_dict(account) if isinstance(account, dict) else None,
            game=Game.from_dict(d.get("game")),
            started_at=_int(d.get("started_at")),
            connected_at=_opt_int(d.get("connected_at")),
            ended_at=_opt_int(d.get("ended_at")),
            end_reason=_opt_str(d.get("end_reason")),
            rejoin_at=_opt_int(d.get("rejoin_at")),
            memory_bytes=_int(d.get("memory_bytes")),
            cpu_percent=_float(d.get("cpu_percent")),
            ping_ms=_opt_float(d.get("ping_ms")),
        )

    @property
    def running(self) -> bool:
        """Not ended yet (what ``"all"`` targets): ``ended_at`` is null."""
        return self.ended_at is None

    @property
    def ready(self) -> bool:
        """Luau runs in it now."""
        return self.state == "ready"

    @property
    def ended(self) -> bool:
        """Gone for good (``ended`` or ``failed``; a ``rejoining`` client comes back)."""
        return self.state in ("ended", "failed")

    @property
    def leaving(self) -> bool:
        """Being stopped: its process exits within about 6 seconds."""
        return self.status == "leaving"

    @property
    def started_datetime(self) -> Optional[datetime]:
        return ms_to_datetime(self.started_at)

    @property
    def ended_datetime(self) -> Optional[datetime]:
        return ms_to_datetime(self.ended_at)


@dataclass(frozen=True)
class LaunchOptions:
    """Launch options (``options`` of ``POST /clients``). Anything left as None
    comes from your saved launch settings in Rove (defaults: lightweight off,
    physics on, 64 MiB Luau memory, 60 minutes, auto-rejoin on, endless on)."""

    minutes: Optional[int] = None
    endless: Optional[bool] = None
    auto_rejoin: Optional[bool] = None
    physics: Optional[bool] = None
    lightweight: Optional[bool] = None
    lua_memory_mib: Optional[int] = None

    def to_dict(self) -> Dict[str, Any]:
        return {k: v for k, v in self.__dict__.items() if v is not None}


@dataclass(frozen=True)
class LaunchResult(Model):
    """``POST /clients``: the batch, how many clients to expect, and the ones
    that appeared within about 4 seconds (later ones show up in ``GET /clients``
    and the event stream)."""

    batch: str = ""
    expected: int = 0
    clients: List[Client] = field(default_factory=list)
    note: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "LaunchResult":
        d = _d(d)
        return cls(
            raw=dict(d),
            batch=_str(d.get("batch")),
            expected=_int(d.get("expected")),
            clients=[Client.from_dict(c) for c in _l(d.get("clients")) if isinstance(c, dict)],
            note=_str(d.get("note")),
        )

    @property
    def client_ids(self) -> List[int]:
        return [c.id for c in self.clients]


@dataclass(frozen=True)
class RejoinResult(Model):
    """``POST /clients/:id/rejoin``: a *new* client replaces the old one
    (which stays in the list, ended)."""

    batch: str = ""
    replaces: int = 0
    same_server: bool = False
    clients: List[Client] = field(default_factory=list)

    @classmethod
    def from_dict(cls, d: Any) -> "RejoinResult":
        d = _d(d)
        return cls(
            raw=dict(d),
            batch=_str(d.get("batch")),
            replaces=_int(d.get("replaces")),
            same_server=_bool(d.get("same_server")),
            clients=[Client.from_dict(c) for c in _l(d.get("clients")) if isinstance(c, dict)],
        )

    @property
    def client(self) -> Optional[Client]:
        """The new client, when it appeared within the answer's wait."""
        return self.clients[0] if self.clients else None


@dataclass(frozen=True)
class Account(Model):
    """A Roblox account in your session (never its sign-in)."""

    id: str = ""
    label: str = ""
    user_id: int = 0
    user_name: str = ""
    display_name: str = ""
    alias: str = ""
    group: str = ""
    favorite: bool = False
    status: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "Account":
        d = _d(d)
        return cls(
            raw=dict(d),
            id=_str(d.get("id")),
            label=_str(d.get("label")),
            user_id=_int(d.get("user_id")),
            user_name=_str(d.get("user_name")),
            display_name=_str(d.get("display_name")),
            alias=_str(d.get("alias")),
            group=_str(d.get("group")),
            favorite=_bool(d.get("favorite")),
            status=_str(d.get("status")),
        )

    @property
    def expired(self) -> bool:
        """Its sign-in has expired: add it again on play.rove.wtf."""
        return self.status == "expired"

    def matches(self, name: Union[str, int]) -> bool:
        """Whether a launch naming ``name`` means this account: the alias,
        display name, user name or Rove id (any case, a leading ``@``
        dropped), or the Roblox user id."""
        want = str(name).strip()
        if want.startswith("@"):
            want = want.lstrip("@")
        want = want.lower()
        if not want:
            return False
        for text in (self.alias, self.display_name, self.user_name, self.id):
            if text and text.lower() == want:
                return True
        return str(self.user_id) == want


@dataclass(frozen=True)
class LogLine(Model):
    """One console line. ``client`` is None in job output and events (the
    client is known there). ``repeat`` > 1: the same line came that many times
    in a row (it can grow later under the same ``seq``)."""

    seq: int = 0
    ts: int = 0
    level: str = ""
    text: str = ""
    repeat: int = 1
    client: Optional[int] = None

    @classmethod
    def from_dict(cls, d: Any) -> "LogLine":
        d = _d(d)
        repeat = _opt_int(d.get("repeat"))
        return cls(
            raw=dict(d),
            seq=_int(d.get("seq")),
            ts=_int(d.get("ts")),
            level=_str(d.get("level")),
            text=_str(d.get("text")),
            repeat=repeat if repeat and repeat > 0 else 1,
            client=_opt_int(d.get("client")),
        )

    @property
    def ts_datetime(self) -> Optional[datetime]:
        return ms_to_datetime(self.ts)


@dataclass(frozen=True)
class LogPage(Model):
    """``GET /logs``. Paging mode: page on with ``after=page.next`` until
    ``more`` is False (a page can be short, even empty, while ``more`` is
    True). Search mode (``search`` True): ``more`` and ``next`` are None,
    newest first, at most 200 lines; ask again with ``before`` = the lowest
    ``seq`` you got, until a page is empty."""

    lines: List[LogLine] = field(default_factory=list)
    next: Optional[int] = None
    more: Optional[bool] = None
    search: bool = False

    @classmethod
    def from_dict(cls, d: Any) -> "LogPage":
        d = _d(d)
        more = d.get("more")
        return cls(
            raw=dict(d),
            lines=[LogLine.from_dict(x) for x in _l(d.get("lines")) if isinstance(x, dict)],
            next=_opt_int(d.get("next")),
            more=more if isinstance(more, bool) else None,
            search=_bool(d.get("search")),
        )

    def __iter__(self) -> Iterator[LogLine]:
        return iter(self.lines)

    def __len__(self) -> int:
        return len(self.lines)


@dataclass(frozen=True)
class ReturnValue(Model):
    """One value a script returned: ``typeof(v)`` and ``tostring(v)`` (cut to 40 and 4000 bytes)."""

    type: str = ""
    value: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "ReturnValue":
        d = _d(d)
        return cls(raw=dict(d), type=_str(d.get("type")), value=_str(d.get("value")))

    def to_python(self) -> Any:
        """``nil`` -> None, ``boolean`` -> bool, ``number`` -> int or float,
        ``string`` -> str; anything else (Vector3, Instance, table...) stays its text."""
        if self.type == "nil":
            return None
        if self.type == "boolean":
            return self.value == "true"
        if self.type == "number":
            text = self.value.strip()
            try:
                if text.lstrip("-").isdigit():
                    return int(text)
                lowered = text.lower()
                if lowered in ("inf", "+inf"):
                    return math.inf
                if lowered == "-inf":
                    return -math.inf
                if lowered in ("nan", "-nan"):
                    return math.nan
                return float(text)
            except ValueError:
                return self.value
        return self.value


@dataclass(frozen=True)
class ClientRun(Model):
    """One client's part of a job.

    ``status``: ``ok`` (``values`` holds what it returned), ``error`` (the
    message is in ``error``, positions as ``script:<line>:``), ``queued`` /
    ``running`` (not finished), or ``not_running``, ``busy``, ``failed``,
    ``ended``, ``timeout``, ``session_ended`` (it didn't run or the client
    went away first). ``output`` is what that client printed during the run.
    """

    client: int = 0
    status: str = ""
    values: List[ReturnValue] = field(default_factory=list)
    error: Optional[str] = None
    output: List[LogLine] = field(default_factory=list)
    output_truncated: bool = False

    @classmethod
    def from_dict(cls, d: Any) -> "ClientRun":
        d = _d(d)
        return cls(
            raw=dict(d),
            client=_int(d.get("client")),
            status=_str(d.get("status")),
            values=[ReturnValue.from_dict(v) for v in _l(d.get("values")) if isinstance(v, dict)],
            error=_opt_str(d.get("error")),
            output=[LogLine.from_dict(x) for x in _l(d.get("output")) if isinstance(x, dict)],
            output_truncated=_bool(d.get("output_truncated")),
        )

    @property
    def ok(self) -> bool:
        return self.status == "ok"

    @property
    def finished(self) -> bool:
        return self.status not in PENDING_RUN_STATUSES

    @property
    def value(self) -> Any:
        """The first returned value as Python (see :meth:`ReturnValue.to_python`), or None."""
        return self.values[0].to_python() if self.values else None

    @property
    def python_values(self) -> List[Any]:
        """Every returned value as Python."""
        return [v.to_python() for v in self.values]

    @property
    def text(self) -> str:
        """The run's output lines joined by newlines."""
        return "\n".join(line.text for line in self.output)


@dataclass(frozen=True)
class Job(Model):
    """A Luau run (``POST /execute`` / ``GET /jobs/:id``). ``state`` is
    ``done`` once no client is ``queued`` or ``running``."""

    job: str = ""
    state: str = "running"
    created: int = 0
    finished: Optional[int] = None
    clients: List[ClientRun] = field(default_factory=list)

    @classmethod
    def from_dict(cls, d: Any) -> "Job":
        d = _d(d)
        return cls(
            raw=dict(d),
            job=_str(d.get("job")),
            state=_str(d.get("state"), "running"),
            created=_int(d.get("created")),
            finished=_opt_int(d.get("finished")),
            clients=[ClientRun.from_dict(c) for c in _l(d.get("clients")) if isinstance(c, dict)],
        )

    @property
    def id(self) -> str:
        """The job id (``job_<16 hex>``)."""
        return self.job

    @property
    def done(self) -> bool:
        return self.state == "done"

    @property
    def ok(self) -> bool:
        """Done, and every client returned ``ok``."""
        return self.done and all(run.ok for run in self.clients)

    @property
    def failures(self) -> List[ClientRun]:
        """Runs that finished without ``ok``."""
        return [run for run in self.clients if run.finished and not run.ok]

    def run_for(self, client: int) -> Optional[ClientRun]:
        """This job's run in ``client``."""
        for run in self.clients:
            if run.client == client:
                return run
        return None

    def raise_for_errors(self) -> "Job":
        """Raise :class:`~rove.errors.JobError` unless every client returned ``ok``; returns self."""
        from .errors import JobError

        if not all(run.ok for run in self.clients):
            raise JobError(self)
        return self

    def __iter__(self) -> Iterator[ClientRun]:
        return iter(self.clients)


@dataclass(frozen=True)
class LastDelivery(Model):
    """A webhook's last delivery attempt."""

    at: int = 0
    ok: bool = False
    status: Optional[int] = None
    error: Optional[str] = None

    @classmethod
    def from_dict(cls, d: Any) -> "LastDelivery":
        d = _d(d)
        return cls(raw=dict(d), at=_int(d.get("at")), ok=_bool(d.get("ok")), status=_opt_int(d.get("status")), error=_opt_str(d.get("error")))


@dataclass(frozen=True)
class Webhook(Model):
    """A webhook. ``secret`` is only there in the answer that made it, and only
    when Rove generated it (shown once). ``disabled`` after 50 failed attempts
    in a row (retries count): delete it and make it again."""

    id: str = ""
    url: str = ""
    events: List[str] = field(default_factory=list)
    clients: List[int] = field(default_factory=list)
    created: int = 0
    failures: int = 0
    disabled: bool = False
    last_delivery: Optional[LastDelivery] = None
    secret: Optional[str] = field(default=None, repr=False)

    @classmethod
    def from_dict(cls, d: Any) -> "Webhook":
        d = _d(d)
        last = d.get("last_delivery")
        return cls(
            raw=dict(d),
            id=_str(d.get("id")),
            url=_str(d.get("url")),
            events=[e for e in _l(d.get("events")) if isinstance(e, str)],
            clients=[c for c in _l(d.get("clients")) if isinstance(c, int) and not isinstance(c, bool)],
            created=_int(d.get("created")),
            failures=_int(d.get("failures")),
            disabled=_bool(d.get("disabled")),
            last_delivery=LastDelivery.from_dict(last) if isinstance(last, dict) else None,
            secret=_opt_str(d.get("secret")),
        )


@dataclass(frozen=True)
class WebhookList(Model):
    """``GET /webhooks``: your webhooks, oldest first, and how many you may have."""

    webhooks: List[Webhook] = field(default_factory=list)
    max: int = 5

    @classmethod
    def from_dict(cls, d: Any) -> "WebhookList":
        d = _d(d)
        return cls(
            raw=dict(d),
            webhooks=[Webhook.from_dict(w) for w in _l(d.get("webhooks")) if isinstance(w, dict)],
            max=_int(d.get("max"), 5),
        )

    def __iter__(self) -> Iterator[Webhook]:
        return iter(self.webhooks)

    def __len__(self) -> int:
        return len(self.webhooks)

    def __getitem__(self, index: int) -> Webhook:
        return self.webhooks[index]

    def get(self, webhook_id: str) -> Optional[Webhook]:
        for hook in self.webhooks:
            if hook.id == webhook_id:
                return hook
        return None


@dataclass(frozen=True)
class WebhookTestResult(Model):
    """``POST /webhooks/:id/test``: what your server answered a ``ping``."""

    delivered: bool = False
    status: Optional[int] = None
    error: Optional[str] = None
    delivery: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "WebhookTestResult":
        d = _d(d)
        return cls(
            raw=dict(d),
            delivered=_bool(d.get("delivered")),
            status=_opt_int(d.get("status")),
            error=_opt_str(d.get("error")),
            delivery=_str(d.get("delivery")),
        )


@dataclass(frozen=True)
class Batch(Model):
    """Launch progress (the event stream's ``batch`` events); the last one has ``done``."""

    id: str = ""
    total: int = 0
    launched: int = 0
    failed: int = 0
    done: bool = False
    cancelled: bool = False
    current: str = ""
    note: str = ""

    @classmethod
    def from_dict(cls, d: Any) -> "Batch":
        d = _d(d)
        return cls(
            raw=dict(d),
            id=_str(d.get("id")),
            total=_int(d.get("total")),
            launched=_int(d.get("launched")),
            failed=_int(d.get("failed")),
            done=_bool(d.get("done")),
            cancelled=_bool(d.get("cancelled")),
            current=_str(d.get("current")),
            note=_str(d.get("note")),
        )


#: Client ids are 32-bit on the server. It cuts a bigger id in a request body down to 32 bits
#: (2**32 + 3 would name client 3), so the SDK refuses those instead of sending them.
MAX_CLIENT_ID = 2**32 - 1


def _checked_id(value: int) -> int:
    if not 0 <= value <= MAX_CLIENT_ID:
        raise ValueError(f"a client id is a whole number from 0 to {MAX_CLIENT_ID}, not {value}")
    return value


def client_id_of(value: Any) -> int:
    """A client id from an int, a :class:`Client`, a client handle, or digits."""
    if isinstance(value, bool):
        raise TypeError("a client id is an integer, not a bool")
    if isinstance(value, int):
        return _checked_id(value)
    ident = getattr(value, "id", None)
    if isinstance(ident, int) and not isinstance(ident, bool):
        return _checked_id(ident)
    if isinstance(value, str) and value.strip().isascii() and value.strip().isdigit():
        return _checked_id(int(value.strip()))
    raise TypeError(f"expected a client id (int), a Client or a client handle, not {type(value).__name__}")


def client_ids_of(values: Sequence[Any]) -> List[int]:
    return [client_id_of(v) for v in values]
