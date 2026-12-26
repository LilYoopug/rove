"""The event stream (``GET /api/v1/events``) with reconnects, sync and asyncio.

What the protocol gives and what the SDK adds:

- Auth goes in the ``Authorization`` header; refusals come back as normal
  HTTP answers and are raised as the matching :class:`~rove.errors.APIError`
  (401, 403, 400 bad filter, 409 not linked, 429 socket limit...).
- The server pings every 20 s (answered automatically) and never sends a
  close code (you see 1005, or 1006 when the connection drops).
- The SDK sends ``{"type": "ping"}`` every ``ping_interval`` seconds, which
  also keeps the Rove session alive, and treats ``idle_timeout`` seconds of
  silence as a dead connection.
- There are no event ids and no resume. After a reconnect the server sends
  ``hello``, ``session`` and a fresh ``clients`` snapshot; the SDK then
  works out the ``client`` changes you missed from that snapshot
  (``resynced=True``) and reads the output you missed back from ``GET
  /logs?after=<last seq>`` (``backfilled=True``), skipping lines already seen.
- Reconnects back off exponentially (``reconnect_delay`` doubling up to
  ``max_reconnect_delay``, with jitter), honour ``Retry-After`` on 429, and
  stop for errors that won't fix themselves (401, 403, 400, and 409 unless
  ``retry_not_linked``) and after ``closing`` (the key was revoked).
"""

from __future__ import annotations

import asyncio
import collections
import inspect
import json
import random
import ssl
import threading
import time
from typing import TYPE_CHECKING, Any, Callable, Deque, Dict, Iterable, Iterator, List, Optional, Sequence, Tuple

from ._base import Config
from ._wire import Endpoint, encode_query
from ._ws import AsyncWebSocket, HandshakeRefused, SyncWebSocket, WSClosed, WSProtocolError
from .errors import (
    APIError,
    AuthenticationError,
    BadRequestError,
    EventStreamError,
    NotFoundError,
    PermissionDeniedError,
    RateLimitError,
    RequestTimeoutError,
    RoveConnectionError,
    RoveError,
    SessionError,
    error_from_response,
)
from .events import (
    EVENT_KINDS,
    ClientEvent,
    ClientsEvent,
    ClosingEvent,
    ConnectedEvent,
    DisconnectedEvent,
    Event,
    HelloEvent,
    OutputEvent,
    PongEvent,
    SessionEvent,
    diff_clients,
    now_ms,
    parse_event,
)
from .models import Client, LogLine, client_id_of

if TYPE_CHECKING:  # pragma: no cover
    from ._async_client import AsyncRove
    from ._client import Rove

__all__ = ["EventStream", "AsyncEventStream"]

Handler = Callable[[Event], Any]
ErrorHandler = Callable[[BaseException, Event], Any]
_SEEN_MAX = 20000
_BACKFILL_PAGES = 10
#: A connection that lasted this long resets the reconnect backoff.
_STABLE_SECONDS = 30.0


class _Common:
    """Settings, handlers and bookkeeping shared by both streams (no I/O)."""

    def __init__(
        self,
        config: Config,
        *,
        kinds: Optional[Iterable[str]] = None,
        clients: Optional[Iterable[Any]] = None,
        reconnect: bool = True,
        max_reconnect_attempts: Optional[int] = None,
        reconnect_delay: float = 1.0,
        max_reconnect_delay: float = 30.0,
        ping_interval: Optional[float] = 30.0,
        idle_timeout: Optional[float] = 60.0,
        connect_timeout: Optional[float] = None,
        backfill_output: bool = True,
        resync_clients: bool = True,
        connection_events: bool = True,
        retry_not_linked: bool = False,
        max_message_size: int = 64 * 1024 * 1024,
    ) -> None:
        self.config = config
        self.kinds: Optional[List[str]] = None
        if kinds is not None:
            names: List[str] = [kinds] if isinstance(kinds, str) else list(kinds)
            for kind in names:
                if kind not in EVENT_KINDS:
                    raise ValueError(f"there is no event kind {kind!r}; kinds are {', '.join(EVENT_KINDS)}")
            self.kinds = list(dict.fromkeys(names))
        self.clients: Optional[List[int]] = None
        if clients is not None:
            given: List[Any] = [clients] if isinstance(clients, int) or hasattr(clients, "id") else list(clients)
            self.clients = [client_id_of(c) for c in given]
        if ping_interval is not None and ping_interval <= 0:
            raise ValueError("ping_interval is a number of seconds above 0 (or None)")
        self.reconnect = reconnect
        self.max_reconnect_attempts = max_reconnect_attempts
        self.reconnect_delay = reconnect_delay
        self.max_reconnect_delay = max_reconnect_delay
        self.ping_interval = ping_interval
        self.idle_timeout = idle_timeout
        self.connect_timeout = connect_timeout or config.timeout
        self.backfill_output = backfill_output
        self.resync_clients = resync_clients
        self.connection_events = connection_events
        self.retry_not_linked = retry_not_linked
        self.max_message_size = max_message_size
        #: The last ``hello`` (the key and the filters the server applied).
        self.hello: Optional[HelloEvent] = None
        #: Whether a connection is up right now.
        self.connected = False
        #: Successful handshakes so far.
        self.connections = 0
        self._handlers: Dict[str, List[Handler]] = collections.defaultdict(list)
        self._queue: Deque[Event] = collections.deque()
        self._known: Dict[int, Client] = {}
        self._have_snapshot = False
        self._snapshot_on_this_socket = False
        # The followed session ended or was unlinked on this socket: the next snapshot is another session's.
        self._session_left = False
        self._last_seq: Optional[int] = None
        self._cursor_ts = 0  # the ts of the line at _last_seq
        # Server time of the first hello: until a line has been seen, a reconnect backfills the lines
        # printed since then (there is no seq to start from yet).
        self._since_at: Optional[int] = None
        # Lines already handed out, by (seq, ts) -> repeat. Not by seq alone: seq numbers start
        # again at 1 in a new session, and the socket follows a relink to a new session by itself.
        self._seen: "collections.OrderedDict[Tuple[int, int], int]" = collections.OrderedDict()
        self._auto_pings = 0
        self._closing = False
        self._closed = False
        self._finished = False
        self._final_error: Optional[BaseException] = None
        self._attempt = 0
        self._reconnect_at = 0.0
        self._connected_at = 0.0
        self._last_ping = 0.0
        self._backfill_pending = False

    # ---------- public state ----------

    @property
    def closed(self) -> bool:
        """``close()`` was called."""
        return self._closed

    @property
    def finished(self) -> bool:
        """The stream is over: closed, revoked, or out of reconnects."""
        return self._finished and not self._queue

    @property
    def known_clients(self) -> Dict[int, Client]:
        """The clients as the stream last saw them (from snapshots and changes)."""
        return dict(self._known)

    # ---------- handlers ----------

    def on(self, event_type: str = "*", handler: Optional[Handler] = None) -> Any:
        """Register ``handler(event)`` for an event ``type`` (``"client"``, ``"job"``, ``"connected"``...)
        or ``"*"`` for all. Also a decorator: ``@stream.on("job")``."""
        if handler is None:

            def decorator(fn: Handler) -> Handler:
                self._handlers[event_type].append(fn)
                return fn

            return decorator
        self._handlers[event_type].append(handler)
        return handler

    def off(self, event_type: str, handler: Handler) -> None:
        if handler in self._handlers.get(event_type, []):
            self._handlers[event_type].remove(handler)

    def _handlers_for(self, event: Event) -> List[Handler]:
        return list(self._handlers.get(event.type, [])) + list(self._handlers.get("*", []))

    # ---------- the handshake ----------

    def _target(self) -> Tuple[Endpoint, str]:
        endpoint = self.config.events_endpoint()
        query: Dict[str, Any] = {}
        if self.kinds is not None:
            query["kinds"] = ",".join(self.kinds)
        if self.clients is not None:
            query["clients"] = ",".join(str(c) for c in self.clients)
        q = encode_query(query)
        return endpoint, endpoint.prefix + "/events" + ("?" + q if q else "")

    def _refusal(self, exc: HandshakeRefused) -> APIError:
        endpoint, target = self._target()
        return error_from_response(exc.status, exc.headers.to_dict(), exc.body, method="GET", url=endpoint.url(target))

    # ---------- reconnect policy ----------

    def _fatal(self, err: BaseException) -> bool:
        if isinstance(err, SessionError):
            return not self.retry_not_linked
        if isinstance(err, RoveConnectionError) and isinstance(err.cause, ssl.SSLCertVerificationError):
            return True  # trying again won't fix a certificate
        if isinstance(err, (AuthenticationError, PermissionDeniedError, BadRequestError, NotFoundError)):
            return True
        # Any other refusal that won't change by itself (a redirect, 405, 413...); 408 and 429 pass.
        return isinstance(err, APIError) and 300 <= err.status < 500 and err.status not in (408, 429)

    def _delay(self, attempt: int, err: Optional[BaseException]) -> float:
        if isinstance(err, RateLimitError) and err.retry_after is not None:
            return max(err.retry_after, 0.5)
        base = min(self.max_reconnect_delay, self.reconnect_delay * (2 ** max(attempt - 1, 0)))
        return base * (0.75 + random.random() / 2)

    def _gives_up(self, attempt: int) -> bool:
        return self.max_reconnect_attempts is not None and attempt > self.max_reconnect_attempts

    def _connect_failed(self, err: RoveError) -> None:
        """A handshake failed: raise if it won't fix itself, else plan the next try."""
        if self._fatal(err) or not self.reconnect or self._closed:
            self._finished = True
            raise err
        self._attempt += 1
        if self._gives_up(self._attempt):
            self._finished = True
            raise err
        delay = self._delay(self._attempt, err)
        if self.connection_events:
            self._queue.append(self._disconnected_event(None, "", str(err), True, delay))
        self._reconnect_at = time.monotonic() + delay

    def _attached(self) -> None:
        self.connections += 1
        self.connected = True
        now = time.monotonic()
        self._connected_at = now
        self._last_ping = now
        self._auto_pings = 0  # pongs owed by a dropped connection never come
        self.hello = None
        self._snapshot_on_this_socket = False
        self._backfill_pending = self.connections > 1
        if self.connection_events:
            self._queue.append(self._connected_event(self._attempt))

    def _detached(self, code: Optional[int], reason: str, error: Optional[str]) -> None:
        """A connection ended: queue ``disconnected`` and plan a reconnect (or finish)."""
        self.connected = False
        if time.monotonic() - self._connected_at >= _STABLE_SECONDS:
            self._attempt = 0
        stop = self._closed or self._closing or not self.reconnect
        if self._closed:
            error = None
        self._attempt += 1
        give_up = not stop and self._gives_up(self._attempt)
        delay = None if stop or give_up else self._delay(self._attempt, None)
        if self.connection_events:
            self._queue.append(self._disconnected_event(code, reason, error, delay is not None, delay))
        if delay is None:
            self._finished = True
            if give_up:
                self._final_error = EventStreamError(f"the event stream dropped and {self.max_reconnect_attempts} reconnects failed ({error or code})")
        else:
            self._reconnect_at = time.monotonic() + delay

    def _take(self) -> Optional[Event]:
        if self._queue:
            return self._queue.popleft()
        if self._finished and self._final_error is not None:
            err, self._final_error = self._final_error, None
            raise err
        return None

    # ---------- turning messages into events ----------

    def _message(self, text: str) -> List[Event]:
        try:
            data = json.loads(text)
        except ValueError:
            return []
        if not isinstance(data, dict):
            return []
        event = parse_event(data)
        if isinstance(event, PongEvent) and self._auto_pings > 0:
            self._auto_pings -= 1
            return []
        if isinstance(event, HelloEvent):
            self.hello = event
            if self._since_at is None and event.at:
                self._since_at = event.at
            return [event]
        if isinstance(event, ClosingEvent):
            self._closing = True
            return [event]
        if isinstance(event, SessionEvent) and event.state != "active":
            self._session_left = True
            self._new_session_ahead()
            return [event]
        if isinstance(event, ClientsEvent):
            # A second snapshot on one socket: the server re-attached it to the session the Discord
            # account linked since, with seq numbers and client ids of its own. Likewise after the
            # followed session ended.
            other_session = self._snapshot_on_this_socket or self._session_left
            if other_session:
                self._new_session_ahead()
            self._snapshot_on_this_socket = True
            self._session_left = False
            out: List[Event] = [event]
            if self.resync_clients and self._have_snapshot:
                # Client ids start at 1 again in another session: its client 1 is not the old client 1.
                out += diff_clients(self._known, event.clients, event.at, replaced=other_session)
            self._known = {c.id: c for c in event.clients}
            self._have_snapshot = True
            return out
        if isinstance(event, ClientEvent):
            if event.change == "removed":
                self._known.pop(event.client.id, None)
            else:
                self._known[event.client.id] = event.client
            return [event]
        if isinstance(event, OutputEvent):
            lines = self._fresh(event.lines)
            if not lines and event.lines:
                return []
            if len(lines) != len(event.lines):
                event = OutputEvent(type=event.type, at=event.at, raw=event.raw, client=event.client, lines=lines, dropped=event.dropped)
            return [event]
        return [event]

    def _backfill_due(self, events: List[Event]) -> bool:
        """After a reconnect, backfill once the snapshot (or hello, without client events) is in."""
        if not self._backfill_pending:
            return False
        for event in events:
            if isinstance(event, ClientsEvent) or (isinstance(event, HelloEvent) and self.kinds is not None and "client" not in self.kinds):
                self._backfill_pending = False
                return True
        return False

    def _new_session_ahead(self) -> None:
        """What follows may come from another session: read it back from its start after a reconnect."""
        if self._last_seq is not None:
            self._last_seq, self._cursor_ts = 0, 0

    def _fresh(self, lines: Sequence[LogLine]) -> List[LogLine]:
        """Lines not seen before (or seen with a lower ``repeat``); remembers them."""
        out = []
        for line in lines:
            key = (line.seq, line.ts)
            before = self._seen.get(key)
            if before is not None and before >= line.repeat:
                continue
            self._seen[key] = line.repeat
            self._seen.move_to_end(key)
            if len(self._seen) > _SEEN_MAX:
                self._seen.popitem(last=False)
            if before is None:
                self._advance(line)
            out.append(line)
        return out

    def _advance(self, line: LogLine) -> None:
        """Move the backfill cursor for a line seen for the first time."""
        if self._last_seq is None or line.seq > self._last_seq:
            self._last_seq, self._cursor_ts = line.seq, line.ts
        elif line.repeat <= 1 and line.ts > self._cursor_ts:
            # A lower seq printed later: within one session seq and ts grow together, so the socket
            # followed a new session whose numbering started again. (A repeat count going up resends
            # an old seq with a new ts; such lines, repeat > 1, never move the cursor back.)
            self._last_seq, self._cursor_ts = line.seq, line.ts

    def _wants_backfill(self) -> bool:
        return self.backfill_output and (self.kinds is None or "output" in self.kinds) and (self._last_seq is not None or self._since_at is not None)

    def _backfill_query(self) -> Tuple[Optional[int], int, int]:
        """(client filter, after, since): page from ``after``; with no line seen yet, keep what was printed since ``since``."""
        client = self.clients[0] if self.clients is not None and len(self.clients) == 1 else None
        since = self._since_at if self._last_seq is None and self._since_at is not None else 0
        return client, self._last_seq or 0, since

    def _backfill_keep(self, line: LogLine, after: int, since: int) -> bool:
        return line.seq > after and line.ts >= since

    def _backfill_events(self, lines: List[LogLine]) -> List[Event]:
        by_client: Dict[int, List[LogLine]] = collections.OrderedDict()
        for line in lines:
            if line.level == "input" or line.client is None:
                continue
            if self.clients is not None and line.client not in self.clients:
                continue
            by_client.setdefault(line.client, []).append(line)
        out: List[Event] = []
        at = now_ms()
        for client, group in by_client.items():
            fresh = self._fresh(group)
            if fresh:
                stripped = [
                    LogLine(raw={k: v for k, v in line.raw.items() if k != "client"}, seq=line.seq, ts=line.ts, level=line.level, text=line.text, repeat=line.repeat)
                    for line in fresh
                ]
                raw = {"type": "output", "client": client, "lines": [line.raw for line in stripped], "at": at}
                out.append(OutputEvent(type="output", at=at, raw=raw, client=client, lines=stripped, backfilled=True))
        return out

    def _connected_event(self, attempt: int) -> ConnectedEvent:
        at = now_ms()
        reconnect = self.connections > 1
        return ConnectedEvent(type="connected", at=at, raw={"type": "connected", "at": at, "reconnect": reconnect, "attempt": attempt}, reconnect=reconnect, attempt=attempt)

    def _disconnected_event(self, code: Optional[int], reason: str, error: Optional[str], will: bool, delay: Optional[float]) -> DisconnectedEvent:
        at = now_ms()
        raw = {"type": "disconnected", "at": at, "code": code, "reason": reason, "error": error, "will_reconnect": will, "delay": delay}
        return DisconnectedEvent(type="disconnected", at=at, raw=raw, code=code, reason=reason, error=error, will_reconnect=will, delay=delay)

    def _timing(self, ws_last_received: float, deadline: Optional[float]) -> Tuple[float, float, float]:
        """(ping due, idle deadline, how long to wait now)."""
        now = time.monotonic()
        due = self._last_ping + self.ping_interval if self.ping_interval else float("inf")
        idle_at = ws_last_received + self.idle_timeout if self.idle_timeout else float("inf")
        until = min(due, idle_at, deadline if deadline is not None else float("inf"))
        return due, idle_at, max(0.0, min(until - now, 3600.0))


class EventStream(_Common):
    """The event stream, blocking.

    Iterate it, pull with :meth:`next_event`, wait for one event with
    :meth:`wait`, or register handlers and :meth:`run` / :meth:`start`::

        with rove.events(kinds=["client", "job"]) as stream:
            for event in stream:
                print(event.type)

    :meth:`close` (from any thread) ends it with a closing handshake.
    """

    def __init__(self, rove: "Rove", **options: Any) -> None:
        super().__init__(rove._config, **options)
        self._rove = rove
        self._ws: Optional[SyncWebSocket] = None
        self._lock = threading.Lock()
        self._wake = threading.Event()
        self._thread: Optional[threading.Thread] = None
        #: The error that stopped :meth:`start`'s thread, if one did.
        self.error: Optional[BaseException] = None

    def __enter__(self) -> "EventStream":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()

    def __iter__(self) -> Iterator[Event]:
        while True:
            event = self.next_event()
            if event is None:
                return
            yield event

    def close(self) -> None:
        """Close the socket (closing handshake) and end the stream; safe from any thread."""
        self._closed = True
        self._wake.set()
        with self._lock:
            ws = self._ws
        if ws is not None:
            try:
                ws.close(1000, "", timeout=2.0)
            except Exception:
                pass
        self._finished = True
        thread = self._thread
        if thread is not None and thread is not threading.current_thread():
            thread.join(5.0)

    def ping(self) -> None:
        """Send ``{"type": "ping"}`` now; a ``pong`` event comes back."""
        with self._lock:
            ws = self._ws
        if ws is None:
            raise EventStreamError("the event stream isn't connected")
        try:
            ws.send_text('{"type":"ping"}')
        except WSClosed as exc:
            raise EventStreamError("the event stream isn't connected") from exc

    def next_event(self, timeout: Optional[float] = None) -> Optional[Event]:
        """The next event, connecting and reconnecting as needed.

        Returns None when ``timeout`` seconds pass first, or when the stream
        is :attr:`finished`. Raises the error that ended it (a 401, 403...)."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            event = self._take()
            if event is not None:
                return event
            if self._finished or self._closed:
                self._finished = True
                return self._take()
            if deadline is not None and time.monotonic() >= deadline:
                return None
            if self._ws is None:
                self._step_connect(deadline)
            else:
                self._step_read(deadline)

    def wait(self, predicate: Callable[[Event], bool], timeout: Optional[float] = None) -> Optional[Event]:
        """Read until an event matches ``predicate`` and return it (events before it are passed over),
        or None after ``timeout`` seconds."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            left = None if deadline is None else deadline - time.monotonic()
            if left is not None and left <= 0:
                return None
            event = self.next_event(left)
            if event is None:
                if self.finished or deadline is not None:
                    return None
                continue
            if predicate(event):
                return event

    def run(self, handler: Optional[Handler] = None, *, on_error: Optional[ErrorHandler] = None) -> None:
        """Read events until :meth:`close` or a fatal error, calling ``handler`` and the registered handlers.

        A handler that raises stops the stream (the exception propagates),
        unless ``on_error(exc, event)`` is given."""
        for event in self:
            for fn in ([handler] if handler else []) + self._handlers_for(event):
                try:
                    fn(event)
                except Exception as exc:  # noqa: BLE001 - handed to on_error
                    if on_error is None:
                        self.close()
                        raise
                    on_error(exc, event)

    def start(self, handler: Optional[Handler] = None, *, on_error: Optional[ErrorHandler] = None) -> threading.Thread:
        """:meth:`run` in a daemon thread; :meth:`close` stops it. A fatal error lands in :attr:`error`."""

        def target() -> None:
            try:
                self.run(handler, on_error=on_error)
            except BaseException as exc:  # noqa: BLE001 - kept for the caller
                self.error = exc

        thread = threading.Thread(target=target, name="rove-events", daemon=True)
        self._thread = thread
        thread.start()
        return thread

    # ---------- steps ----------

    def _connect(self) -> SyncWebSocket:
        endpoint, target = self._target()
        try:
            return SyncWebSocket.connect(
                endpoint,
                target,
                self.config.base_headers(True),
                timeout=self.connect_timeout,
                ssl_context=self.config.ssl_context,
                max_message_size=self.max_message_size,
            )
        except HandshakeRefused as exc:
            raise self._refusal(exc) from None
        except WSProtocolError as exc:
            raise EventStreamError(f"bad WebSocket handshake: {exc}", close_code=exc.code) from None
        except OSError as exc:
            if isinstance(exc, TimeoutError) or type(exc).__name__ == "timeout":
                raise RequestTimeoutError(f"GET {endpoint.url(target)}: couldn't connect in time", cause=exc) from None
            raise RoveConnectionError(f"GET {endpoint.url(target)}: couldn't connect ({exc})", cause=exc) from None
        except Exception as exc:  # malformed answers and the like
            raise EventStreamError(f"the event stream handshake failed: {exc}") from None

    def _step_connect(self, deadline: Optional[float]) -> None:
        now = time.monotonic()
        if now < self._reconnect_at:
            until = self._reconnect_at if deadline is None else min(self._reconnect_at, deadline)
            self._wake.wait(max(0.0, until - now))
            return
        try:
            ws = self._connect()
        except RoveError as exc:
            self._connect_failed(exc)
            return
        with self._lock:
            if self._closed:
                ws.close(timeout=1.0)
                self._finished = True
                return
            self._ws = ws
        self._attached()

    def _drop(self, code: Optional[int], reason: str, error: Optional[str]) -> None:
        with self._lock:
            ws, self._ws = self._ws, None
        if ws is not None:
            ws._abort(code or 1006, reason)
        self._detached(code, reason, error)

    def _step_read(self, deadline: Optional[float]) -> None:
        ws = self._ws
        assert ws is not None
        due, idle_at, wait = self._timing(ws.last_received, deadline)
        now = time.monotonic()
        if now >= due:
            try:
                self._auto_pings += 1
                ws.send_text('{"type":"ping"}')
            except WSClosed as exc:
                self._drop(exc.code, exc.reason, "the connection dropped")
                return
            self._last_ping = now
            return
        if now >= idle_at:
            self._drop(1006, "", f"nothing received for {self.idle_timeout:g} s")
            return
        try:
            message = ws.recv(timeout=max(wait, 0.001))
        except WSClosed as exc:
            self._drop(exc.code, exc.reason, None if (self._closed or self._closing) else "the server closed the connection")
            return
        except EventStreamError as exc:
            self._drop(exc.close_code, "", str(exc))
            return
        if message is None or message.text is None:
            return
        events = self._message(message.text)
        self._queue.extend(events)
        if self._backfill_due(events) and self._wants_backfill():
            self._queue.extend(self._backfill())

    def _backfill(self) -> List[Event]:
        client, after, since = self._backfill_query()
        start = after
        lines: List[LogLine] = []
        try:
            for _ in range(_BACKFILL_PAGES):
                page = self._rove.logs.list(client, after=after, limit=1000)
                lines += [line for line in page.lines if self._backfill_keep(line, start, since)]
                if not page.more or page.next is None or page.next <= after:
                    break
                after = page.next
        except RoveError:
            return []
        return self._backfill_events(lines)


class AsyncEventStream(_Common):
    """The event stream for asyncio: ``async for``, :meth:`next_event`, :meth:`wait`, or handlers and :meth:`run`.

    ::

        async with arove.events(kinds=["job"]) as stream:
            async for event in stream:
                ...
    """

    def __init__(self, rove: "AsyncRove", **options: Any) -> None:
        super().__init__(rove._config, **options)
        self._rove = rove
        self._ws: Optional[AsyncWebSocket] = None
        self._wake: Optional[asyncio.Event] = None
        self._task: Optional["asyncio.Task[None]"] = None
        self.error: Optional[BaseException] = None

    async def __aenter__(self) -> "AsyncEventStream":
        return self

    async def __aexit__(self, *exc: Any) -> None:
        await self.close()

    def __aiter__(self) -> "AsyncEventStream":
        return self

    async def __anext__(self) -> Event:
        event = await self.next_event()
        if event is None:
            raise StopAsyncIteration
        return event

    def _event(self) -> asyncio.Event:
        if self._wake is None:
            self._wake = asyncio.Event()
        return self._wake

    async def close(self) -> None:
        self._closed = True
        self._event().set()
        ws = self._ws
        if ws is not None:
            try:
                await ws.close(1000, "", timeout=2.0)
            except Exception:
                pass
        self._finished = True
        task = self._task
        if task is not None and task is not asyncio.current_task() and not task.done():
            try:
                await asyncio.wait_for(asyncio.shield(task), 5.0)
            except BaseException:
                pass

    async def ping(self) -> None:
        ws = self._ws
        if ws is None:
            raise EventStreamError("the event stream isn't connected")
        try:
            await ws.send_text('{"type":"ping"}')
        except WSClosed as exc:
            raise EventStreamError("the event stream isn't connected") from exc

    async def next_event(self, timeout: Optional[float] = None) -> Optional[Event]:
        """The next event; None when ``timeout`` passes first or the stream is :attr:`finished`."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            event = self._take()
            if event is not None:
                return event
            if self._finished or self._closed:
                self._finished = True
                return self._take()
            if deadline is not None and time.monotonic() >= deadline:
                return None
            if self._ws is None:
                await self._step_connect(deadline)
            else:
                await self._step_read(deadline)

    async def wait(self, predicate: Callable[[Event], bool], timeout: Optional[float] = None) -> Optional[Event]:
        """Read until an event matches ``predicate`` and return it, or None after ``timeout`` seconds."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            left = None if deadline is None else deadline - time.monotonic()
            if left is not None and left <= 0:
                return None
            event = await self.next_event(left)
            if event is None:
                if self.finished or deadline is not None:
                    return None
                continue
            if predicate(event):
                return event

    async def run(self, handler: Optional[Handler] = None, *, on_error: Optional[ErrorHandler] = None) -> None:
        """Read events until :meth:`close`, calling ``handler`` and the registered handlers (sync or async)."""
        async for event in self:
            for fn in ([handler] if handler else []) + self._handlers_for(event):
                try:
                    result = fn(event)
                    if inspect.isawaitable(result):
                        await result
                except Exception as exc:  # noqa: BLE001 - handed to on_error
                    if on_error is None:
                        await self.close()
                        raise
                    outcome = on_error(exc, event)
                    if inspect.isawaitable(outcome):
                        await outcome

    def start(self, handler: Optional[Handler] = None, *, on_error: Optional[ErrorHandler] = None) -> "asyncio.Task[None]":
        """:meth:`run` as a task; ``await stream.close()`` stops it. A fatal error lands in :attr:`error`."""

        async def target() -> None:
            try:
                await self.run(handler, on_error=on_error)
            except asyncio.CancelledError:
                raise
            except BaseException as exc:  # noqa: BLE001 - kept for the caller
                self.error = exc

        self._task = asyncio.ensure_future(target())
        return self._task

    # ---------- steps ----------

    async def _connect(self) -> AsyncWebSocket:
        endpoint, target = self._target()
        try:
            return await AsyncWebSocket.connect(
                endpoint,
                target,
                self.config.base_headers(True),
                timeout=self.connect_timeout,
                ssl_context=self.config.ssl_context,
                max_message_size=self.max_message_size,
            )
        except HandshakeRefused as exc:
            raise self._refusal(exc) from None
        except WSProtocolError as exc:
            raise EventStreamError(f"bad WebSocket handshake: {exc}", close_code=exc.code) from None
        except asyncio.TimeoutError as exc:
            raise RequestTimeoutError(f"GET {endpoint.url(target)}: couldn't connect in time", cause=exc) from None
        except (OSError, ConnectionError) as exc:
            raise RoveConnectionError(f"GET {endpoint.url(target)}: couldn't connect ({exc})", cause=exc) from None
        except Exception as exc:
            raise EventStreamError(f"the event stream handshake failed: {exc}") from None

    async def _step_connect(self, deadline: Optional[float]) -> None:
        now = time.monotonic()
        if now < self._reconnect_at:
            until = self._reconnect_at if deadline is None else min(self._reconnect_at, deadline)
            try:
                await asyncio.wait_for(self._event().wait(), max(0.0, until - now))
            except asyncio.TimeoutError:
                pass
            return
        try:
            ws = await self._connect()
        except RoveError as exc:
            self._connect_failed(exc)
            return
        if self._closed:
            await ws.close(timeout=1.0)
            self._finished = True
            return
        self._ws = ws
        self._attached()

    def _drop(self, code: Optional[int], reason: str, error: Optional[str]) -> None:
        ws, self._ws = self._ws, None
        if ws is not None:
            ws._abort(code or 1006, reason)
        self._detached(code, reason, error)

    async def _step_read(self, deadline: Optional[float]) -> None:
        ws = self._ws
        assert ws is not None
        due, idle_at, wait = self._timing(ws.last_received, deadline)
        now = time.monotonic()
        if now >= due:
            try:
                self._auto_pings += 1
                await ws.send_text('{"type":"ping"}')
            except WSClosed as exc:
                self._drop(exc.code, exc.reason, "the connection dropped")
                return
            self._last_ping = now
            return
        if now >= idle_at:
            self._drop(1006, "", f"nothing received for {self.idle_timeout:g} s")
            return
        try:
            message = await ws.recv(timeout=max(wait, 0.001))
        except WSClosed as exc:
            self._drop(exc.code, exc.reason, None if (self._closed or self._closing) else "the server closed the connection")
            return
        except EventStreamError as exc:
            self._drop(exc.close_code, "", str(exc))
            return
        if message is None or message.text is None:
            return
        events = self._message(message.text)
        self._queue.extend(events)
        if self._backfill_due(events) and self._wants_backfill():
            self._queue.extend(await self._backfill())

    async def _backfill(self) -> List[Event]:
        client, after, since = self._backfill_query()
        start = after
        lines: List[LogLine] = []
        try:
            for _ in range(_BACKFILL_PAGES):
                page = await self._rove.logs.list(client, after=after, limit=1000)
                lines += [line for line in page.lines if self._backfill_keep(line, start, since)]
                if not page.more or page.next is None or page.next <= after:
                    break
                after = page.next
        except RoveError:
            return []
        return self._backfill_events(lines)

