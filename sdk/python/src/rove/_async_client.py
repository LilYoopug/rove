"""The asyncio client: ``AsyncRove`` (same features as ``Rove``, every call awaited)."""

from __future__ import annotations

import asyncio
import ssl
import time
from typing import Any, AsyncIterator, Collection, List, Mapping, Optional, Sequence, Union

from . import _ops as ops
from ._async_transport import AsyncTransport
from ._base import Config
from ._client import TERMINAL, Until, _mcp_launch_error, _names, _poll_delays, _private_launch_args, _ready, _until
from ._streams import AsyncEventStream
from .errors import ClientEndedError, ConflictError, JobTimeoutError, MCPError, NotFoundError, WaitTimeoutError
from .input import AsyncInputMixin, T, _Spec, finish, helper_timeout
from .mcp import AsyncMCP, launched_ids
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

__all__ = ["AsyncRove", "AsyncClientHandle", "AsyncClients", "AsyncJobs", "AsyncLogs", "AsyncAccounts", "AsyncWebhooks"]


class AsyncRove:
    """A client for the Rove API for asyncio code. Same parameters as :class:`~rove.Rove`.

    ::

        async with AsyncRove() as rove:
            status = await rove.status()
            job = await rove.execute("return 1 + 1")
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
        self._transport = AsyncTransport(self._config)
        self.clients = AsyncClients(self)
        self.jobs = AsyncJobs(self)
        self.logs = AsyncLogs(self)
        self.accounts = AsyncAccounts(self)
        self.webhooks = AsyncWebhooks(self)
        self.mcp = AsyncMCP(self._transport)

    @property
    def base_url(self) -> str:
        return self._config.base_url

    @property
    def key_hint(self) -> str:
        return self._config.key_hint

    @property
    def user_agent(self) -> str:
        return self._config.user_agent

    def __repr__(self) -> str:
        return f"AsyncRove(base_url={self.base_url!r}, key={self.key_hint!r})"

    async def __aenter__(self) -> "AsyncRove":
        return self

    async def __aexit__(self, *exc: Any) -> None:
        await self.close()

    async def close(self) -> None:
        await self._transport.close()

    async def index(self) -> ApiIndex:
        return await self._transport.call(ops.index())

    async def status(self) -> Status:
        return await self._transport.call(ops.status())

    async def execute(
        self,
        source: str,
        clients: Any = "all",
        *,
        wait: bool = True,
        timeout: Optional[float] = 60.0,
        raise_on_error: bool = False,
        poll_interval: float = 1.0,
    ) -> Job:
        """See :meth:`rove.Rove.execute`."""
        if not wait:
            job = await self._transport.call(ops.execute(source, clients, wait=False))
            return job.raise_for_errors() if raise_on_error and job.done else job
        if timeout is not None and (isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or timeout < 0):
            raise ValueError("timeout is a number of seconds (or None)")
        started = time.monotonic()
        hold = ops.EXECUTE_MAX_WAIT if timeout is None else min(float(timeout), ops.EXECUTE_MAX_WAIT)
        job = await self._transport.call(ops.execute(source, clients, wait=True, timeout=hold))
        if not job.done:
            left = None if timeout is None else max(0.0, timeout - (time.monotonic() - started))
            job = await self.jobs.wait(job, timeout=left, poll_interval=poll_interval)
        if raise_on_error:
            job.raise_for_errors()
        return job

    def events(self, kinds: Optional[Any] = None, clients: Optional[Any] = None, **options: Any) -> AsyncEventStream:
        """The event stream (see :meth:`rove.Rove.events`); ``async for event in stream``."""
        return AsyncEventStream(self, kinds=kinds, clients=clients, **options)

    def client(self, client: Any) -> "AsyncClientHandle":
        return AsyncClientHandle(self, client_id_of(client))


class AsyncClientHandle(AsyncInputMixin):
    """One client by id, for asyncio: ``arove.client(3)``."""

    def __init__(self, rove: AsyncRove, client_id: int) -> None:
        self._rove = rove
        self.id = client_id

    def __repr__(self) -> str:
        return f"AsyncClientHandle(id={self.id})"

    def __eq__(self, other: object) -> bool:
        return isinstance(other, AsyncClientHandle) and other.id == self.id and other._rove is self._rove

    def __hash__(self) -> int:
        return hash(("AsyncClientHandle", self.id))

    async def get(self) -> Client:
        return await self._rove.clients.get(self.id)

    refresh = get

    async def stop(self) -> List[int]:
        return await self._rove.clients.stop(self.id)

    async def rejoin(self, *, same_server: bool = True) -> RejoinResult:
        return await self._rove.clients.rejoin(self.id, same_server=same_server)

    async def remove(self) -> None:
        await self._rove.clients.remove(self.id)

    async def wait(self, until: Until = "ready", *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        return await self._rove.clients.wait(self.id, until, timeout=timeout, poll_interval=poll_interval)

    async def wait_ready(self, *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        return await self._rove.clients.wait_ready(self.id, timeout=timeout, poll_interval=poll_interval)

    async def execute(self, source: str, *, wait: bool = True, timeout: Optional[float] = 60.0, raise_on_error: bool = False) -> ClientRun:
        job = await self._rove.execute(source, [self.id], wait=wait, timeout=timeout, raise_on_error=raise_on_error)
        run = job.run_for(self.id)
        if run is None:  # pragma: no cover
            raise NotFoundError(f"client {self.id} isn't in job {job.id}", status=404, code="client_not_found")
        return run

    async def eval(self, source: str, *, timeout: Optional[float] = 60.0) -> Any:
        return (await self.execute(source, timeout=timeout, raise_on_error=True)).value

    async def logs(self, *, after: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        return await self._rove.logs.list(self.id, after=after, limit=limit)

    def follow_logs(self, **options: Any) -> AsyncIterator[LogLine]:
        return self._rove.logs.follow(self.id, **options)

    def events(self, kinds: Optional[Any] = None, **options: Any) -> AsyncEventStream:
        return self._rove.events(kinds=kinds, clients=[self.id], **options)

    async def _run_input(self, spec: "_Spec[T]") -> T:
        job = await self._rove.execute(spec.source, [self.id], wait=True, timeout=helper_timeout(spec))
        return finish(spec, job, self.id)


class AsyncClients:
    """``arove.clients`` (see :class:`rove.Clients`)."""

    def __init__(self, rove: AsyncRove) -> None:
        self._rove = rove
        self._t = rove._transport

    async def list(self) -> List[Client]:
        return await self._t.call(ops.clients_list())

    async def get(self, client: Any) -> Client:
        return await self._t.call(ops.client_get(client))

    async def launch(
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
        """See :meth:`rove.Clients.launch`."""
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
        before = {c.id for c in await self.list()} if wait else set()
        if op is None:
            result = await self._launch_private(private_link or "", place_id, account, accounts, server_mode, sandbox, job_id, stagger_seconds, options, option_kwargs)
        else:
            result = await self._t.call(op)
        if not wait:
            return result
        clients = await self._wait_new(before, result, wait_timeout)
        return LaunchResult(raw=dict(result.raw, clients=[c.raw for c in clients]), batch=result.batch, expected=result.expected, clients=clients, note=result.note)

    async def _launch_private(self, private_link: str, place_id: Any, account: Any, accounts: Any, server_mode: Any, sandbox: Any, job_id: Any, stagger: Any, options: Any, option_kwargs: Mapping[str, Any]) -> LaunchResult:
        args = _private_launch_args(private_link, place_id, server_mode, sandbox, job_id, stagger, options, option_kwargs)
        names = _names(account, accounts)
        if names:
            if all(isinstance(n, str) and ops.ACCOUNT_ID.match(n) for n in names):
                args["account_ids"] = list(dict.fromkeys(names))
            else:
                args["account_ids"] = [a.id for a in ops.pick_accounts(await self._rove.accounts.list(), names)]
        try:
            answer = await self._rove.mcp.call_tool("join_game", args)
        except MCPError as err:
            raise _mcp_launch_error(err) from None
        clients = []
        for cid in launched_ids(answer.text):
            try:
                clients.append(await self.get(cid))
            except NotFoundError:
                pass
        expected = len(args.get("account_ids") or []) or 1
        raw = {"batch": "", "expected": expected, "clients": [c.raw for c in clients], "note": answer.text, "via": "mcp"}
        return LaunchResult(raw=raw, batch="", expected=expected, clients=clients, note=answer.text)

    async def _wait_new(self, before: Collection[int], result: LaunchResult, timeout: float) -> List[Client]:
        deadline = time.monotonic() + timeout
        delays = _poll_delays(1.0)
        while True:
            fresh = [c for c in await self.list() if c.id not in before]
            settled = [c for c in fresh if c.ready or c.ended]
            if len(fresh) >= max(result.expected, 1) and len(settled) == len(fresh):
                return fresh
            if time.monotonic() >= deadline:
                raise WaitTimeoutError(f"the launch's clients weren't all ready within {timeout:g} s", client=fresh)
            await asyncio.sleep(min(next(delays), max(0.0, deadline - time.monotonic())))

    async def sandbox(self, count: int = 1, *, wait: bool = False, **options: Any) -> LaunchResult:
        return await self.launch(sandbox=True if count == 1 else count, wait=wait, **options)

    async def stop(self, clients: Any) -> List[int]:
        if isinstance(clients, str):
            if clients == "all":
                return await self.stop_all()
            raise ValueError('clients is "all", a client id, or a list of client ids')
        if isinstance(clients, int) or hasattr(clients, "id"):
            return await self._t.call(ops.client_stop(clients))
        return await self._t.call(ops.clients_stop(list(clients)))

    async def stop_all(self, *, missing_ok: bool = True) -> List[int]:
        """See :meth:`rove.Clients.stop_all` (clients waiting to auto-rejoin are stopped too)."""
        stopped: List[int] = []
        nothing: Optional[ConflictError] = None
        try:
            stopped = await self._t.call(ops.clients_stop("all"))
        except ConflictError as err:
            if err.code != "no_clients":
                raise
            nothing = err
        # Also any that came back from a rejoin in the meantime (and so missed "all").
        left = [c.id for c in await self.list() if (c.state == "rejoining" or c.running) and c.id not in stopped]
        for start in range(0, len(left), 50):
            stopped = stopped + await self._t.call(ops.clients_stop(left[start : start + 50]))
        if not stopped and nothing is not None and not missing_ok:
            raise nothing
        return stopped

    async def rejoin(self, client: Any, *, same_server: bool = True) -> RejoinResult:
        return await self._t.call(ops.client_rejoin(client, same_server))

    async def remove(self, client: Any) -> None:
        await self._t.call(ops.client_remove(client))

    async def remove_ended(self) -> List[int]:
        removed = []
        for c in await self.list():
            if c.ended_at is not None and c.rejoin_at is None:
                try:
                    await self.remove(c.id)
                    removed.append(c.id)
                except (NotFoundError, ConflictError):
                    pass
        return removed

    async def wait(self, client: Any, until: Until = "ready", *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        cid = client_id_of(client)
        test = _until(until)
        deadline = time.monotonic() + timeout
        delays = _poll_delays(poll_interval)
        while True:
            last = await self.get(cid)
            if test(last):
                return last
            if last.state in TERMINAL:
                raise ClientEndedError(f"client {cid} {last.state}: {last.end_reason or 'no reason given'}", client=last)
            if time.monotonic() >= deadline:
                raise WaitTimeoutError(f"client {cid} is still {last.state} ({last.status}) after {timeout:g} s", client=last)
            await asyncio.sleep(min(next(delays), max(0.0, deadline - time.monotonic())))

    async def wait_ready(self, client: Any, *, timeout: float = 120.0, poll_interval: float = 1.0) -> Client:
        return await self.wait(client, _ready, timeout=timeout, poll_interval=poll_interval)


class AsyncJobs:
    def __init__(self, rove: AsyncRove) -> None:
        self._t = rove._transport

    async def get(self, job: Any) -> Job:
        return await self._t.call(ops.job_get(job.id if isinstance(job, Job) else job))

    async def wait(self, job: Any, *, timeout: Optional[float] = 60.0, poll_interval: float = 1.0, raise_on_error: bool = False) -> Job:
        current = job if isinstance(job, Job) else await self.get(job)
        deadline = None if timeout is None else time.monotonic() + timeout
        delays = _poll_delays(poll_interval)
        while not current.done:
            if deadline is not None and time.monotonic() >= deadline:
                raise JobTimeoutError(f"job {current.id} is still running after {timeout:g} s", job=current)
            pause = next(delays)
            if deadline is not None:
                pause = min(pause, max(0.0, deadline - time.monotonic()))
            await asyncio.sleep(pause)
            current = await self.get(current.id)
        if raise_on_error:
            current.raise_for_errors()
        return current


class AsyncLogs:
    def __init__(self, rove: AsyncRove) -> None:
        self._t = rove._transport

    async def list(self, client: Any = None, *, after: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        return await self._t.call(ops.logs(client, after=after, limit=limit))

    async def search(self, query: str, client: Any = None, *, before: Optional[int] = None, limit: Optional[int] = None) -> LogPage:
        return await self._t.call(ops.logs_search(query, client, before=before, limit=limit))

    async def iter(self, client: Any = None, *, after: int = 0, page_size: int = 1000, levels: Optional[Collection[str]] = None) -> AsyncIterator[LogLine]:
        while True:
            page = await self.list(client, after=after, limit=page_size)
            for line in page.lines:
                if levels is None or line.level in levels:
                    yield line
            if not page.more or page.next is None or page.next <= after:
                return
            after = page.next

    async def search_iter(self, query: str, client: Any = None, *, max_pages: Optional[int] = None) -> AsyncIterator[LogLine]:
        before: Optional[int] = None
        pages = 0
        while max_pages is None or pages < max_pages:
            page = await self.search(query, client, before=before)
            pages += 1
            if not page.lines:
                return
            for line in page.lines:
                yield line
            lowest = min(line.seq for line in page.lines)
            if before is not None and lowest >= before:
                return
            before = lowest

    async def tail(self, client: Any = None, n: int = 50) -> List[LogLine]:
        last: List[LogLine] = []
        async for line in self.iter(client):
            last.append(line)
            if len(last) > n:
                del last[0]
        return last

    async def follow(
        self,
        client: Any = None,
        *,
        after: Optional[int] = None,
        tail: int = 0,
        poll_interval: float = 1.0,
        levels: Optional[Collection[str]] = None,
        timeout: Optional[float] = None,
    ) -> AsyncIterator[LogLine]:
        deadline = None if timeout is None else time.monotonic() + timeout
        if after is None:
            after = 0
            backlog: List[LogLine] = []
            while True:
                page = await self.list(client, after=after, limit=1000)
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
            page = await self.list(client, after=after, limit=1000)
            for line in page.lines:
                if levels is None or line.level in levels:
                    yield line
            if page.next is not None and page.next > after:
                after = page.next
            if page.more:
                continue
            pause = poll_interval if deadline is None else min(poll_interval, max(0.0, deadline - time.monotonic()))
            await asyncio.sleep(pause)


class AsyncAccounts:
    def __init__(self, rove: AsyncRove) -> None:
        self._t = rove._transport

    async def list(self) -> List[Account]:
        return await self._t.call(ops.accounts_list())

    async def get(self, name: Union[str, int]) -> Account:
        return ops.pick_accounts(await self.list(), [name])[0]


class AsyncWebhooks:
    def __init__(self, rove: AsyncRove) -> None:
        self._t = rove._transport

    async def list(self) -> WebhookList:
        return await self._t.call(ops.webhooks_list())

    async def get(self, webhook_id: str) -> Webhook:
        hook = (await self.list()).get(webhook_id)
        if hook is None:
            raise NotFoundError("No such webhook", status=404, code="webhook_not_found")
        return hook

    async def create(self, url: str, *, events: Optional[Sequence[str]] = None, clients: Optional[Sequence[Any]] = None, secret: Optional[str] = None) -> Webhook:
        return await self._t.call(ops.webhook_create(url, events=events, clients=clients, secret=secret))

    async def remove(self, webhook: Any) -> None:
        await self._t.call(ops.webhook_remove(webhook))

    async def test(self, webhook: Any) -> WebhookTestResult:
        return await self._t.call(ops.webhook_test(webhook))

    verify = staticmethod(verify_webhook)
