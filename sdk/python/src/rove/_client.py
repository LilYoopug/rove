"""The blocking client: ``Rove``."""

from __future__ import annotations

import json
import ssl
import time
from typing import Any, Callable, Collection, Dict, Iterator, List, Mapping, Optional, Sequence, Union

from . import _ops as ops
from ._base import Config
from ._streams import EventStream
from ._transport import SyncTransport
from .errors import APIError, ClientEndedError, ConflictError, JobTimeoutError, MCPError, NotFoundError, WaitTimeoutError, error_from_response
from .input import InputMixin, T, _Spec, finish, helper_timeout
from .mcp import MCP, launched_ids
from .models import (
    Account,
    ApiIndex,
    Client,
    ClientRun,
    Job,
    LaunchOptions,
    LaunchResult,
    LogLine,
    LogPage,
    RejoinResult,
    Status,
    Webhook,
    WebhookList,
    WebhookTestResult,
    client_id_of,
)
from .webhooks import verify_webhook

__all__ = ["Rove", "ClientHandle", "Clients", "Jobs", "Logs", "Accounts", "Webhooks"]

Until = Union[str, Collection[str], Callable[[Client], bool]]
TERMINAL = ("ended", "failed")


def _until(until: Until) -> Callable[[Client], bool]:
    if callable(until):
        return until
    states = {until} if isinstance(until, str) else set(until)
    return lambda c: c.state in states


def _ready(client: Client) -> bool:
    """Luau runs in it and it isn't being stopped (a stopped client stays ``ready`` with status ``leaving`` for a few seconds)."""
    return client.ready and not client.leaving


def _poll_delays(interval: float) -> Iterator[float]:
    """0.25 s, 0.5 s, then ``interval``: quick answers for quick jobs, then a steady pace."""
    for first in (0.25, 0.5):
        if first < interval:
            yield first
    while True:
        yield interval


def _private_launch_args(
    private_link: str,
    place_id: Optional[int],
    server_mode: Optional[str],
    sandbox: Any,
    job_id: Optional[str],
    stagger_seconds: Optional[int],
    options: Any,
    option_kwargs: Mapping[str, Any],
) -> Dict[str, Any]:
    if not isinstance(private_link, str) or not private_link.strip():
        raise ValueError("private_link is the private server's share link")
    if len(private_link) > 400:
        raise ValueError("private_link is at most 400 characters")
    if sandbox not in (None, False) or job_id is not None:
        raise ValueError("a private-server launch takes no sandbox and no job_id")
    if stagger_seconds is not None or options is not None or any(v is not None for v in option_kwargs.values()):
        raise ValueError("a private-server launch uses your saved launch settings; options and stagger_seconds can't be set for it")
    args: Dict[str, Any] = {"private_link": private_link.strip()}
    if place_id is not None:
        if not isinstance(place_id, int) or isinstance(place_id, bool) or place_id <= 0:
            raise ValueError("place_id is a positive integer")
        args["place_id"] = place_id
    if server_mode is not None:
        if server_mode not in ops.SERVER_MODES:
            raise ValueError("server_mode is any, same or spread")
        args["server_mode"] = server_mode
    return args


def _names(account: Any, accounts: Any) -> List[Union[str, int]]:
    if account is not None and accounts is not None:
        raise ValueError('name the account with "account" (one) or "accounts" (a list), not both')
    if account is not None:
        return [account]
    if accounts is not None:
        if isinstance(accounts, (str, bytes)):
            raise TypeError("accounts is a list; for one account use account=")
        return [a for a in accounts if str(a).strip()]
    return []


_CODE_STATUS = {
    "bad_request": 400,
    "unauthorized": 401,
    "missing_scope": 403,
    "account_not_found": 404,
    "client_not_found": 404,
    "not_linked": 409,
    "session_ended": 409,
    "no_clients": 409,
    "rate_limited": 429,
}


def _mcp_launch_error(err: MCPError) -> APIError:
    """A failed MCP launch tool as the error the REST launch would have given."""
    data = err.data if isinstance(err.data, dict) else {}
    raw_code = data.get("code")
    code = raw_code if isinstance(raw_code, str) else "rejected"
    raw_message = data.get("error")
    message = raw_message if isinstance(raw_message, str) else err.message
    body: Dict[str, Any] = {"error": {"code": code, "message": message}}
    headers = {}
    if isinstance(data.get("retry_after"), (int, float)) and not isinstance(data.get("retry_after"), bool):
        body["error"]["retry_after"] = data["retry_after"]
        headers["retry-after"] = str(int(data["retry_after"]))
    return error_from_response(_CODE_STATUS.get(code, 422), headers, json.dumps(body).encode(), method="POST", url="mcp:join_game")


class Rove:
    """A client for the Rove API (blocking; thread-safe).

    ::

        from rove import Rove

        rove = Rove()                        # key from ROVE_API_KEY
        print(rove.status().session)
        job = rove.execute("return game.PlaceId")

    Parameters: ``api_key`` (default ``$ROVE_API_KEY``, then ``$ROVE_KEY``),
    ``base_url`` (default ``$ROVE_API_URL``, then ``$ROVE_BASE_URL``, or ``https://api.rove.wtf/api/v1``;
    a bare origin gets ``/api/v1``),
    ``timeout`` (seconds per request, default 30), ``max_retries`` (default 3),
    ``retry_max_wait`` (the longest ``Retry-After`` to wait out by itself,
    default 60), ``user_agent`` (added after ``rove-sdk-python/1.0.0``),
    ``ssl_context``, ``headers`` (extra request headers), ``mcp_url``.
    """

    def __init__(
        self,
        api_key: Optional[str] = None,
        *,
        base_url: Optional[str] = None,
        timeout: Optional[float] = None,
        max_retries: Optional[int] = None,
        retry_max_wait: Optional[float] = None,
        user_agent: Optional[str] = None,
        ssl_context: Optional[ssl.SSLContext] = None,
        headers: Optional[Mapping[str, str]] = None,
        mcp_url: Optional[str] = None,
    ) -> None:
        self._config = Config.build(api_key, base_url, timeout, max_retries, retry_max_wait, user_agent, ssl_context, headers, mcp_url)
        self._transport = SyncTransport(self._config)
        self.clients = Clients(self)
        self.jobs = Jobs(self)
        self.logs = Logs(self)
        self.accounts = Accounts(self)
        self.webhooks = Webhooks(self)
        self.mcp = MCP(self._transport)

    # ---------- basics ----------

    @property
    def base_url(self) -> str:
        return self._config.base_url

    @property
    def key_hint(self) -> str:
        """``rove_<id>_…``: the key's public part (safe to log)."""
        return self._config.key_hint

    @property
    def user_agent(self) -> str:
        return self._config.user_agent

    def __repr__(self) -> str:
        return f"Rove(base_url={self.base_url!r}, key={self.key_hint!r})"

    def __enter__(self) -> "Rove":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()

    def close(self) -> None:
        """Close kept-alive connections."""
        self._transport.close()

    def index(self) -> ApiIndex:
        """``GET /api/v1`` (no key needed): name, version and docs link."""
        return self._transport.call(ops.index())

    def status(self) -> Status:
        """``GET /status``: your key, Discord account, session and the server's load. Never 409:
        an unreachable session shows as ``session.linked/active == False``."""
        return self._transport.call(ops.status())

    # ---------- running Luau ----------

    def execute(
        self,
        source: str,
        clients: Any = "all",
        *,
        wait: bool = True,
        timeout: Optional[float] = 60.0,
        raise_on_error: bool = False,
        poll_interval: float = 1.0,
    ) -> Job:
        """Run Luau in clients (``"all"`` running ones, an id, a Client, or a list) and return the job.

        ``wait`` (default): until every client finished, up to ``timeout``
        seconds (None: as long as it takes; the server gives up on a client
        after 10 minutes), holding the first request up to 60 s and then
        polling ``GET /jobs/:id``; a job still running then raises
        :class:`~rove.errors.JobTimeoutError` (with the job). ``wait=False``
        answers at once with the job ``running``. ``raise_on_error``: raise
        :class:`~rove.errors.JobError` unless every client returned ``ok``.
        """
        if not wait:
            job = self._transport.call(ops.execute(source, clients, wait=False))
            return job.raise_for_errors() if raise_on_error and job.done else job
        if timeout is not None and (isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or timeout < 0):
            raise ValueError("timeout is a number of seconds (or None)")
        started = time.monotonic()
        hold = ops.EXECUTE_MAX_WAIT if timeout is None else min(float(timeout), ops.EXECUTE_MAX_WAIT)
        job = self._transport.call(ops.execute(source, clients, wait=True, timeout=hold))
        if not job.done:
            left = None if timeout is None else max(0.0, timeout - (time.monotonic() - started))
            job = self.jobs.wait(job, timeout=left, poll_interval=poll_interval)
        if raise_on_error:
            job.raise_for_errors()
        return job

    def events(self, kinds: Optional[Any] = None, clients: Optional[Any] = None, **options: Any) -> EventStream:
        """The event stream (not connected until you iterate it or call ``run``/``start``/``next_event``).

        ``kinds``: any of ``client``, ``output``, ``job``, ``batch`` (default all);
        ``clients``: only these client ids. Options: ``reconnect`` (True),
        ``max_reconnect_attempts`` (None = forever), ``reconnect_delay`` (1),
        ``max_reconnect_delay`` (30), ``ping_interval`` (30), ``idle_timeout``
        (60), ``backfill_output`` (True), ``resync_clients`` (True),
        ``connection_events`` (True), ``retry_not_linked`` (False)."""
        return EventStream(self, kinds=kinds, clients=clients, **options)

    def client(self, client: Any) -> "ClientHandle":
        """A handle on one client (no request is made): its actions and the input helpers."""
        return ClientHandle(self, client_id_of(client))


class ClientHandle(InputMixin):
    """One client by id: ``rove.client(3)``. Actions, Luau, logs, events and input helpers."""

    def __init__(self, rove: Rove, client_id: int) -> None:
        self._rove = rove
        self.id = client_id

    def __repr__(self) -> str:
        return f"ClientHandle(id={self.id})"

    def __eq__(self, other: object) -> bool:
        return isinstance(other, ClientHandle) and other.id == self.id and other._rove is self._rove

    def __hash__(self) -> int:
        return hash(("ClientHandle", self.id))

    def get(self) -> Client:
        """The client now (``GET /clients/:id``)."""
        return self._rove.clients.get(self.id)

    refresh = get

    def stop(self) -> List[int]:
        return self._rove.clients.stop(self.id)

    def rejoin(self, *, same_server: bool = True) -> RejoinResult:
        return self._rove.clients.rejoin(self.id, same_server=same_server)

    def remove(self) -> None:
        self._rove.clients.remove(self.id)

    def wait(self, until: Until = "ready", *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        return self._rove.clients.wait(self.id, until, timeout=timeout, poll_interval=poll_interval)

    def wait_ready(self, *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        return self._rove.clients.wait_ready(self.id, timeout=timeout, poll_interval=poll_interval)

    def execute(self, source: str, *, wait: bool = True, timeout: Optional[float] = 60.0, raise_on_error: bool = False) -> ClientRun:
        """Run Luau in this client and return its run (status, values, error, output)."""
        job = self._rove.execute(source, [self.id], wait=wait, timeout=timeout, raise_on_error=raise_on_error)
        run = job.run_for(self.id)
        if run is None:  # pragma: no cover - the server always lists the targeted client
            raise NotFoundError(f"client {self.id} isn't in job {job.id}", status=404, code="client_not_found")
        return run

    def eval(self, source: str, *, timeout: Optional[float] = 60.0) -> Any:
        """Run Luau and return its first value as Python; raises :class:`~rove.errors.JobError` on errors."""
        return self.execute(source, timeout=timeout, raise_on_error=True).value

    def logs(self, *, after: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        return self._rove.logs.list(self.id, after=after, limit=limit)

    def follow_logs(self, **options: Any) -> Iterator[LogLine]:
        return self._rove.logs.follow(self.id, **options)

    def events(self, kinds: Optional[Any] = None, **options: Any) -> EventStream:
        return self._rove.events(kinds=kinds, clients=[self.id], **options)

    def _run_input(self, spec: "_Spec[T]") -> T:
        job = self._rove.execute(spec.source, [self.id], wait=True, timeout=helper_timeout(spec))
        return finish(spec, job, self.id)


class Clients:
    """``rove.clients``: list, get, launch, stop, rejoin, remove, wait."""

    def __init__(self, rove: Rove) -> None:
        self._rove = rove
        self._t = rove._transport

    def list(self) -> List[Client]:
        """Every client in your session (ended ones stay until removed)."""
        return self._t.call(ops.clients_list())

    def get(self, client: Any) -> Client:
        """One client; :class:`~rove.errors.NotFoundError` (``client_not_found``) if there's no such id."""
        return self._t.call(ops.client_get(client))

    def launch(
        self,
        place_id: Optional[int] = None,
        *,
        account: Optional[Union[str, int]] = None,
        accounts: Optional[Sequence[Union[str, int]]] = None,
        sandbox: Union[bool, int, None] = None,
        job_id: Optional[str] = None,
        private_link: Optional[str] = None,
        server_mode: Optional[str] = None,
        stagger_seconds: Optional[int] = None,
        options: Union[LaunchOptions, Mapping[str, Any], None] = None,
        wait: bool = False,
        wait_timeout: float = 180.0,
        minutes: Optional[int] = None,
        endless: Optional[bool] = None,
        auto_rejoin: Optional[bool] = None,
        physics: Optional[bool] = None,
        lightweight: Optional[bool] = None,
        lua_memory_mib: Optional[int] = None,
    ) -> LaunchResult:
        """Launch clients: a game (``place_id`` + ``account``/``accounts``: label, user name, display
        name, Rove account id or Roblox user id), a server (``job_id``), a private server
        (``private_link``, through Rove's MCP endpoint since the REST launch can't carry one), or
        ``sandbox=True`` / a count (1-8; your session's cap is 3 in production).

        ``server_mode``: ``any``, ``same`` or ``spread``. Options (``minutes`` 1-60, ``endless``,
        ``auto_rejoin``, ``physics``, ``lightweight``, ``lua_memory_mib`` 8-512) default to your saved
        launch settings. ``wait=True`` waits (up to ``wait_timeout``) until every client of the
        launch is ready or gone, and returns them as they are then.
        """
        option_kwargs = dict(minutes=minutes, endless=endless, auto_rejoin=auto_rejoin, physics=physics, lightweight=lightweight, lua_memory_mib=lua_memory_mib)
        op = None
        if private_link is not None:
            _private_launch_args(private_link, place_id, server_mode, sandbox, job_id, stagger_seconds, options, option_kwargs)
        else:
            op = ops.launch(
                place_id,
                account=account,
                accounts=accounts,
                sandbox=sandbox,
                job_id=job_id,
                server_mode=server_mode,
                stagger_seconds=stagger_seconds,
                options=options,
                **{k: v for k, v in option_kwargs.items() if v is not None},
            )
        before = {c.id for c in self.list()} if wait else set()
        if op is None:
            result = self._launch_private(private_link or "", place_id, account, accounts, server_mode, sandbox, job_id, stagger_seconds, options, option_kwargs)
        else:
            result = self._t.call(op)
        if not wait:
            return result
        clients = self._wait_new(before, result, wait_timeout)
        return LaunchResult(raw=dict(result.raw, clients=[c.raw for c in clients]), batch=result.batch, expected=result.expected, clients=clients, note=result.note)

    def _launch_private(self, private_link: str, place_id: Any, account: Any, accounts: Any, server_mode: Any, sandbox: Any, job_id: Any, stagger: Any, options: Any, option_kwargs: Mapping[str, Any]) -> LaunchResult:
        args = _private_launch_args(private_link, place_id, server_mode, sandbox, job_id, stagger, options, option_kwargs)
        names = _names(account, accounts)
        if names:
            if all(isinstance(n, str) and ops.ACCOUNT_ID.match(n) for n in names):
                args["account_ids"] = list(dict.fromkeys(names))
            else:
                args["account_ids"] = [a.id for a in ops.pick_accounts(self._rove.accounts.list(), names)]
        try:
            answer = self._rove.mcp.call_tool("join_game", args)
        except MCPError as err:
            raise _mcp_launch_error(err) from None
        clients = []
        for cid in launched_ids(answer.text):
            try:
                clients.append(self.get(cid))
            except NotFoundError:
                pass
        expected = len(args.get("account_ids") or []) or 1
        raw = {"batch": "", "expected": expected, "clients": [c.raw for c in clients], "note": answer.text, "via": "mcp"}
        return LaunchResult(raw=raw, batch="", expected=expected, clients=clients, note=answer.text)

    def _wait_new(self, before: Collection[int], result: LaunchResult, timeout: float) -> List[Client]:
        deadline = time.monotonic() + timeout
        delays = _poll_delays(1.0)
        while True:
            fresh = [c for c in self.list() if c.id not in before]
            settled = [c for c in fresh if c.ready or c.ended]
            if len(fresh) >= max(result.expected, 1) and len(settled) == len(fresh):
                return fresh
            if time.monotonic() >= deadline:
                raise WaitTimeoutError(f"the launch's clients weren't all ready within {timeout:g} s", client=fresh)
            time.sleep(min(next(delays), max(0.0, deadline - time.monotonic())))

    def sandbox(self, count: int = 1, *, wait: bool = False, **options: Any) -> LaunchResult:
        """Launch ``count`` sandbox clients (Luau with a fixture world, no Roblox account)."""
        return self.launch(sandbox=True if count == 1 else count, wait=wait, **options)

    def stop(self, clients: Any) -> List[int]:
        """Stop one client (id, Client, handle), several (a list) or ``"all"``; returns the ids stopping.
        Works on ended clients too (no-op) and cancels a planned auto-rejoin."""
        if isinstance(clients, str):
            if clients == "all":
                return self.stop_all()
            raise ValueError('clients is "all", a client id, or a list of client ids')
        if isinstance(clients, int) or hasattr(clients, "id"):
            return self._t.call(ops.client_stop(clients))
        return self._t.call(ops.clients_stop(list(clients)))

    def stop_all(self, *, missing_ok: bool = True) -> List[int]:
        """Stop every client that runs or waits to rejoin. With none: [] (or 409 ``no_clients`` if not ``missing_ok``).

        The server's ``"all"`` leaves out clients waiting to auto-rejoin (their ``ended_at`` is set),
        which would come back seconds later; they are stopped by id too, which cancels the rejoin,
        and so is one that came back from a rejoin while this ran."""
        stopped: List[int] = []
        nothing: Optional[ConflictError] = None
        try:
            stopped = self._t.call(ops.clients_stop("all"))
        except ConflictError as err:
            if err.code != "no_clients":
                raise
            nothing = err
        # Also any that came back from a rejoin in the meantime (and so missed "all").
        left = [c.id for c in self.list() if (c.state == "rejoining" or c.running) and c.id not in stopped]
        for start in range(0, len(left), 50):
            stopped = stopped + self._t.call(ops.clients_stop(left[start : start + 50]))
        if not stopped and nothing is not None and not missing_ok:
            raise nothing
        return stopped

    def rejoin(self, client: Any, *, same_server: bool = True) -> RejoinResult:
        """Leave and join again (same server by default): a *new* client replaces it (``replaces``)."""
        return self._t.call(ops.client_rejoin(client, same_server))

    def remove(self, client: Any) -> None:
        """Remove an ended client from the list (409 ``client_running`` if it still runs)."""
        self._t.call(ops.client_remove(client))

    def remove_ended(self) -> List[int]:
        """Remove every ended or failed client; returns their ids."""
        removed = []
        for c in self.list():
            if c.ended_at is not None and c.rejoin_at is None:
                try:
                    self.remove(c.id)
                    removed.append(c.id)
                except (NotFoundError, ConflictError):
                    pass
        return removed

    def wait(self, client: Any, until: Until = "ready", *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        """Poll until the client matches ``until`` (a state, states, or a predicate) and return it.

        Raises :class:`~rove.errors.WaitTimeoutError` on timeout and
        :class:`~rove.errors.ClientEndedError` if it ends or fails first."""
        cid = client_id_of(client)
        test = _until(until)
        deadline = time.monotonic() + timeout
        delays = _poll_delays(poll_interval)
        last: Optional[Client] = None
        while True:
            last = self.get(cid)
            if test(last):
                return last
            if last.state in TERMINAL:
                raise ClientEndedError(f"client {cid} {last.state}: {last.end_reason or 'no reason given'}", client=last)
            if time.monotonic() >= deadline:
                raise WaitTimeoutError(f"client {cid} is still {last.state} ({last.status}) after {timeout:g} s", client=last)
            time.sleep(min(next(delays), max(0.0, deadline - time.monotonic())))

    def wait_ready(self, client: Any, *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        """Wait until Luau runs in the client (state ``ready``, and not being stopped)."""
        return self.wait(client, _ready, timeout=timeout, poll_interval=poll_interval)


class Jobs:
    """``rove.jobs``: a run's result, and waiting for one."""

    def __init__(self, rove: Rove) -> None:
        self._rove = rove
        self._t = rove._transport

    def get(self, job: Any) -> Job:
        """``GET /jobs/:id`` (kept 15 minutes after it finished, on the server process that ran it)."""
        return self._t.call(ops.job_get(job.id if isinstance(job, Job) else job))

    def wait(self, job: Any, *, timeout: Optional[float] = 60.0, poll_interval: float = 1.0, raise_on_error: bool = False) -> Job:
        """Poll until the job is done; :class:`~rove.errors.JobTimeoutError` (with the job) after ``timeout``."""
        current = job if isinstance(job, Job) else self.get(job)
        deadline = None if timeout is None else time.monotonic() + timeout
        delays = _poll_delays(poll_interval)
        while not current.done:
            if deadline is not None and time.monotonic() >= deadline:
                raise JobTimeoutError(f"job {current.id} is still running after {timeout:g} s", job=current)
            pause = next(delays)
            if deadline is not None:
                pause = min(pause, max(0.0, deadline - time.monotonic()))
            time.sleep(pause)
            current = self.get(current.id)
        if raise_on_error:
            current.raise_for_errors()
        return current


class Logs:
    """``rove.logs``: client output, paged by ``seq``, searched, or followed."""

    def __init__(self, rove: Rove) -> None:
        self._rove = rove
        self._t = rove._transport

    def list(self, client: Any = None, *, after: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        """One page: lines after ``after`` (oldest first) from the newest 5000 of the session
        (or of ``client``). Page on with ``after=page.next`` while ``page.more``."""
        return self._t.call(ops.logs(client, after=after, limit=limit))

    def search(self, query: str, client: Any = None, *, before: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        """Search the session's whole history (case-insensitive, newest first, at most 200 a page);
        older hits with ``before=<lowest seq you got>``."""
        return self._t.call(ops.logs_search(query, client, before=before, limit=limit))

    def iter(self, client: Any = None, *, after: int = 0, page_size: int = 1000, levels: Optional[Collection[str]] = None) -> Iterator[LogLine]:
        """Every line after ``after``, page by page (``levels`` filters here, not on the server)."""
        while True:
            page = self.list(client, after=after, limit=page_size)
            for line in page.lines:
                if levels is None or line.level in levels:
                    yield line
            if not page.more or page.next is None or page.next <= after:
                return
            after = page.next

    def search_iter(self, query: str, client: Any = None, *, max_pages: Optional[int] = None) -> Iterator[LogLine]:
        """Every hit, newest first, paging with ``before``."""
        before: Optional[int] = None
        pages = 0
        while max_pages is None or pages < max_pages:
            page = self.search(query, client, before=before)
            pages += 1
            if not page.lines:
                return
            yield from page.lines
            lowest = min(line.seq for line in page.lines)
            if before is not None and lowest >= before:
                return
            before = lowest

    def tail(self, client: Any = None, n: int = 50) -> List[LogLine]:
        """The newest ``n`` lines."""
        last: List[LogLine] = []
        for line in self.iter(client):
            last.append(line)
            if len(last) > n:
                del last[0]
        return last

    def follow(
        self,
        client: Any = None,
        *,
        after: Optional[int] = None,
        tail: int = 0,
        poll_interval: float = 1.0,
        levels: Optional[Collection[str]] = None,
        timeout: Optional[float] = None,
    ) -> Iterator[LogLine]:
        """New lines as they come (``tail -f``), polling ``GET /logs`` every ``poll_interval`` s.

        Starts after ``after``, or at the end (with the last ``tail`` lines first).
        Runs until you stop iterating, or ``timeout`` seconds."""
        deadline = None if timeout is None else time.monotonic() + timeout
        if after is None:
            after = 0
            backlog: List[LogLine] = []
            while True:
                page = self.list(client, after=after, limit=1000)
                backlog.extend(page.lines)
                backlog = backlog[-tail:] if tail > 0 else []
                if page.next is not None and page.next > after:
                    after = page.next
                if not page.more:
                    break
            for line in backlog:
                if levels is None or line.level in levels:
                    yield line
        while deadline is None or time.monotonic() < deadline:
            page = self.list(client, after=after, limit=1000)
            for line in page.lines:
                if levels is None or line.level in levels:
                    yield line
            if page.next is not None and page.next > after:
                after = page.next
            if page.more:
                continue
            pause = poll_interval if deadline is None else min(poll_interval, max(0.0, deadline - time.monotonic()))
            time.sleep(pause)


class Accounts:
    """``rove.accounts``: your Roblox accounts (never their sign-ins). Needs the ``accounts`` scope."""

    def __init__(self, rove: Rove) -> None:
        self._t = rove._transport

    def list(self) -> List[Account]:
        return self._t.call(ops.accounts_list())

    def get(self, name: Union[str, int]) -> Account:
        """The account a launch naming ``name`` would use (same rules as the server)."""
        return ops.pick_accounts(self.list(), [name])[0]


class Webhooks:
    """``rove.webhooks``: list, create, remove, test. Webhooks belong to your Discord account, not the key."""

    def __init__(self, rove: Rove) -> None:
        self._t = rove._transport

    def list(self) -> WebhookList:
        return self._t.call(ops.webhooks_list())

    def get(self, webhook_id: str) -> Webhook:
        hook = self.list().get(webhook_id)
        if hook is None:
            raise NotFoundError("No such webhook", status=404, code="webhook_not_found")
        return hook

    def create(self, url: str, *, events: Optional[Sequence[str]] = None, clients: Optional[Sequence[Any]] = None, secret: Optional[str] = None) -> Webhook:
        """Register a webhook for ``client`` and/or ``job`` events (default both), optionally only for
        some clients. Leave ``secret`` out and Rove makes one, returned once in ``webhook.secret``."""
        return self._t.call(ops.webhook_create(url, events=events, clients=clients, secret=secret))

    def remove(self, webhook: Any) -> None:
        self._t.call(ops.webhook_remove(webhook))

    def test(self, webhook: Any) -> WebhookTestResult:
        """Send a ``ping`` now (no retries) and say what your server answered."""
        return self._t.call(ops.webhook_test(webhook))

    verify = staticmethod(verify_webhook)
