"""The asyncio HTTP transport: keep-alive connections over asyncio streams, retries, error mapping."""

from __future__ import annotations

import asyncio
import socket
import ssl
import time
from typing import Any, Dict, List, Optional, Tuple

from ._base import Config, Op, Response, RetryPolicy, T, TransportFailure, gone_after_retry
from ._transport import POOL_IDLE_SECONDS, POOL_MAX_IDLE, READ_CHUNK, default_ssl_context
from ._wire import Endpoint, HTTPProtocolError, IncompleteResponse, ResponseParser, build_request, encode_query
from .errors import error_from_response

__all__ = ["AsyncTransport", "open_stream"]


async def open_stream(
    endpoint: Endpoint, timeout: float, ssl_context: Optional[ssl.SSLContext]
) -> Tuple[asyncio.StreamReader, asyncio.StreamWriter]:
    """Connected asyncio streams to ``endpoint`` (TLS with SNI and certificate checks when https/wss)."""
    kwargs: Dict[str, Any] = {"limit": 2 ** 20}
    if endpoint.tls:
        kwargs["ssl"] = ssl_context or default_ssl_context()
        kwargs["server_hostname"] = endpoint.host
    reader, writer = await asyncio.wait_for(asyncio.open_connection(endpoint.host, endpoint.port, **kwargs), timeout)
    sock = writer.get_extra_info("socket")
    if sock is not None:
        try:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except (OSError, AttributeError):  # pragma: no cover
            pass
    return reader, writer


class _AConn:
    __slots__ = ("reader", "writer", "key", "loop", "idle_since")

    def __init__(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, key: Tuple[str, str, int]) -> None:
        self.reader = reader
        self.writer = writer
        self.key = key
        self.loop = asyncio.get_running_loop()
        self.idle_since = time.monotonic()

    def usable(self) -> bool:
        if self.loop is not asyncio.get_running_loop() or self.loop.is_closed():
            return False
        if time.monotonic() - self.idle_since > POOL_IDLE_SECONDS:
            return False
        if self.writer.is_closing() or self.reader.at_eof():
            return False
        # Anything already buffered means the server said something unasked.
        return not getattr(self.reader, "_buffer", b"")

    def close(self) -> None:
        try:
            if not self.loop.is_closed():
                self.writer.close()
        except Exception:  # pragma: no cover - closing a dead transport
            pass


class _APool:
    def __init__(self) -> None:
        self._idle: List[_AConn] = []
        self._closed = False

    def take(self, key: Tuple[str, str, int]) -> Optional[_AConn]:
        while True:
            for i in range(len(self._idle) - 1, -1, -1):
                conn = self._idle[i]
                if conn.key == key:
                    del self._idle[i]
                    break
            else:
                return None
            if conn.usable():
                return conn
            conn.close()

    def give(self, conn: _AConn) -> None:
        conn.idle_since = time.monotonic()
        if self._closed:
            conn.close()
            return
        self._idle.append(conn)
        while len(self._idle) > POOL_MAX_IDLE:
            self._idle.pop(0).close()

    async def close(self) -> None:
        self._closed = True
        idle, self._idle = self._idle, []
        for conn in idle:
            conn.close()
            try:
                if conn.loop is asyncio.get_running_loop():
                    await asyncio.wait_for(conn.writer.wait_closed(), 1.0)
            except Exception:
                pass


class AsyncTransport:
    """Sends :class:`~rove._base.Op` requests from asyncio code."""

    def __init__(self, config: Config) -> None:
        self.config = config
        self.retry = RetryPolicy(config.max_retries, config.retry_max_wait)
        self._pool = _APool()
        self._sleep = asyncio.sleep

    async def close(self) -> None:
        await self._pool.close()

    def _target(self, op: "Op[Any]") -> Tuple[Endpoint, str]:
        endpoint = op.endpoint or self.config.endpoint
        path = op.path if op.absolute else endpoint.prefix + op.path
        query = encode_query(op.query)
        return endpoint, path + ("?" + query if query else "")

    async def _exchange(self, op: "Op[Any]", endpoint: Endpoint, target: str, timeout: float) -> Response:
        body = op.body_bytes()
        headers = self.config.base_headers(op.auth)
        if body is not None:
            headers["Content-Type"] = "application/json"
        if op.headers:
            headers.update(op.headers)
        key = (endpoint.scheme, endpoint.host, endpoint.port)
        started = time.monotonic()
        conn = self._pool.take(key)
        reused = conn is not None
        if conn is None:
            try:
                reader, writer = await open_stream(endpoint, min(timeout, self.config.timeout), self.config.ssl_context)
            except asyncio.TimeoutError as exc:
                raise TransportFailure("connect", exc, timeout=True) from exc
            except (OSError, ssl.SSLError) as exc:
                raise TransportFailure("connect", exc) from exc
            conn = _AConn(reader, writer, key)
        try:
            # Built here and never kept in a variable: the raw request holds the key in clear.
            conn.writer.write(build_request(op.method, target, endpoint.host_header, headers.items(), body))
            await asyncio.wait_for(conn.writer.drain(), timeout)
        except asyncio.TimeoutError as exc:
            conn.close()
            raise TransportFailure("send", exc, timeout=True, reused=reused) from exc
        except (OSError, ConnectionError) as exc:
            conn.close()
            raise TransportFailure("send", exc, reused=reused, stale=reused) from exc
        except BaseException:
            conn.close()
            raise
        parser = ResponseParser(op.method)
        deadline = time.monotonic() + timeout
        try:
            while not parser.done:
                left = deadline - time.monotonic()
                if left <= 0:
                    raise asyncio.TimeoutError()
                chunk = await asyncio.wait_for(conn.reader.read(READ_CHUNK), left)
                if not chunk:
                    parser.feed_eof()
                    break
                parser.feed(chunk)
        except asyncio.TimeoutError as exc:
            conn.close()
            raise TransportFailure("receive", exc, timeout=True, reused=reused) from exc
        except IncompleteResponse as exc:
            conn.close()
            raise TransportFailure("receive", exc, reused=reused, stale=reused and not exc.received_any) from exc
        except (OSError, ConnectionError, HTTPProtocolError) as exc:
            conn.close()
            stale = reused and not parser.received_any and not isinstance(exc, HTTPProtocolError)
            raise TransportFailure("receive", exc, reused=reused, stale=stale) from exc
        except BaseException:
            conn.close()  # cancelled mid-answer: the connection can't be reused
            raise
        if parser.keep_alive:
            self._pool.give(conn)
        else:
            conn.close()
        return Response(
            status=parser.status,
            headers=parser.headers,
            body=parser.body,
            method=op.method,
            url=endpoint.url(target),
            elapsed=time.monotonic() - started,
        )

    async def send(self, op: "Op[Any]") -> Response:
        """Send ``op`` with retries; returns a 2xx :class:`Response` or raises an error."""
        endpoint, target = self._target(op)
        timeout = max(op.timeout or 0.0, self.config.timeout)
        attempt = 0
        stale_retries = 0
        maybe_applied = False  # an earlier attempt may have done what was asked
        while True:
            try:
                response = await self._exchange(op, endpoint, target, timeout)
            except TransportFailure as failure:
                if failure.stale and op.safe_to_repeat and stale_retries < 2:
                    stale_retries += 1
                    maybe_applied = maybe_applied or failure.request_sent
                    continue
                delay = self.retry.after_failure(op, failure, attempt)
                if delay is None:
                    raise failure.to_error(op, endpoint.url(target)) from failure.cause
                maybe_applied = maybe_applied or failure.request_sent
                await self._sleep(delay)
                attempt += 1
                continue
            if response.status >= 300:  # 3xx too: a redirect is never followed
                gone = gone_after_retry(op, response, maybe_applied)
                if gone is not None:
                    return gone
                err = error_from_response(
                    response.status, response.headers.to_dict(), response.body, method=op.method, url=response.url
                )
                delay = self.retry.after_error(op, err, attempt)
                if delay is None:
                    raise err
                if err.status >= 500 and err.code != "disabled":
                    maybe_applied = True
                await self._sleep(delay)
                attempt += 1
                continue
            return response

    async def call(self, op: "Op[T]") -> T:
        response = await self.send(op)
        if op.parse is None:
            raise TypeError("this request has no parser; use send()")
        return op.parse(response)
