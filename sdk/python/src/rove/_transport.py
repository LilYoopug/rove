"""The blocking HTTP transport: ``http.client`` with kept-alive connections, retries, error mapping."""

from __future__ import annotations

import http.client
import select
import socket
import ssl
import threading
import time
from typing import Any, List, Mapping, Optional, Tuple, cast

from ._base import Config, Op, Response, RetryPolicy, T, TransportFailure, gone_after_retry
from ._wire import MAX_BODY, Endpoint, Headers, HTTPProtocolError, encode_query
from .errors import error_from_response

__all__ = ["SyncTransport", "open_socket", "default_ssl_context"]

POOL_IDLE_SECONDS = 20.0
POOL_MAX_IDLE = 8
READ_CHUNK = 65536


def default_ssl_context() -> ssl.SSLContext:
    """Certificates and host names checked (the system's trust store), HTTP/1.1 offered over ALPN."""
    ctx = ssl.create_default_context()
    ctx.set_alpn_protocols(["http/1.1"])
    return ctx


def open_socket(endpoint: Endpoint, timeout: float, ssl_context: Optional[ssl.SSLContext]) -> socket.socket:
    """A connected socket to ``endpoint`` (TLS with SNI and certificate checks when https/wss).

    The event stream's WebSocket uses this; HTTP requests go through ``http.client``."""
    sock = socket.create_connection((endpoint.host, endpoint.port), timeout=timeout)
    try:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    except OSError:  # pragma: no cover - not every socket type has it
        pass
    if endpoint.tls:
        ctx = ssl_context or default_ssl_context()
        try:
            sock = ctx.wrap_socket(sock, server_hostname=endpoint.host)
        except BaseException:
            sock.close()
            raise
    return sock


class _Conn:
    """One kept-alive ``http.client`` connection."""

    __slots__ = ("http", "key", "idle_since")

    def __init__(self, conn: http.client.HTTPConnection, key: Tuple[str, str, int]) -> None:
        self.http = conn
        self.key = key
        self.idle_since = time.monotonic()

    @property
    def sock(self) -> Optional[socket.socket]:
        return self.http.sock

    def usable(self) -> bool:
        """Still open, and the server hasn't sent or closed anything since its last answer."""
        sock = self.http.sock
        if sock is None or time.monotonic() - self.idle_since > POOL_IDLE_SECONDS:
            return False
        try:
            if isinstance(sock, ssl.SSLSocket) and sock.pending():
                return False
            readable, _, _ = select.select([sock], [], [], 0)
        except (OSError, ValueError):
            return False
        return not readable

    def close(self) -> None:
        try:
            self.http.close()
        except OSError:  # pragma: no cover
            pass


class _Pool:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._idle: List[_Conn] = []
        self._closed = False

    def take(self, key: Tuple[str, str, int]) -> Optional[_Conn]:
        with self._lock:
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

    def give(self, conn: _Conn) -> None:
        conn.idle_since = time.monotonic()
        with self._lock:
            if self._closed:
                conn.close()
                return
            self._idle.append(conn)
            while len(self._idle) > POOL_MAX_IDLE:
                self._idle.pop(0).close()

    def close(self) -> None:
        with self._lock:
            self._closed = True
            idle, self._idle = self._idle, []
        for conn in idle:
            conn.close()


def _read_body(resp: http.client.HTTPResponse) -> bytes:
    """The whole body, refusing answers over ``MAX_BODY``; a body cut short raises ``IncompleteRead``."""
    if resp.length is not None:
        if resp.length > MAX_BODY:
            raise HTTPProtocolError(f"the answer is larger than {MAX_BODY} bytes")
        return resp.read()  # checks the Content-Length was met
    chunks: List[bytes] = []
    total = 0
    while True:
        chunk = resp.read(READ_CHUNK)
        if not chunk:
            return b"".join(chunks)
        total += len(chunk)
        if total > MAX_BODY:
            raise HTTPProtocolError(f"the answer is larger than {MAX_BODY} bytes")
        chunks.append(chunk)


class SyncTransport:
    """Sends :class:`~rove._base.Op` requests; thread-safe."""

    def __init__(self, config: Config) -> None:
        self.config = config
        self.retry = RetryPolicy(config.max_retries, config.retry_max_wait)
        self._pool = _Pool()
        self._sleep = time.sleep

    def close(self) -> None:
        self._pool.close()

    # ---------- one exchange ----------

    def _target(self, op: "Op[Any]") -> Tuple[Endpoint, str]:
        endpoint = op.endpoint or self.config.endpoint
        path = op.path if op.absolute else endpoint.prefix + op.path
        query = encode_query(op.query)
        return endpoint, path + ("?" + query if query else "")

    def _connect(self, endpoint: Endpoint, timeout: float) -> http.client.HTTPConnection:
        conn: http.client.HTTPConnection
        if endpoint.tls:
            conn = http.client.HTTPSConnection(endpoint.host, endpoint.port, timeout=timeout, context=self.config.ssl_context or default_ssl_context())
        else:
            conn = http.client.HTTPConnection(endpoint.host, endpoint.port, timeout=timeout)
        try:
            conn.connect()  # TLS: SNI and certificate checks happen here
        except BaseException:
            conn.close()
            raise
        return conn

    def _exchange(self, op: "Op[Any]", endpoint: Endpoint, target: str, timeout: float) -> Response:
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
                conn = _Conn(self._connect(endpoint, min(timeout, self.config.timeout)), key)
            except socket.timeout as exc:
                raise TransportFailure("connect", exc, timeout=True) from exc
            except (OSError, ssl.SSLError, http.client.HTTPException) as exc:
                raise TransportFailure("connect", exc) from exc
        h = conn.http
        try:
            h.timeout = timeout
            if h.sock is not None:
                h.sock.settimeout(timeout)
            # http.client only iterates the names and calls items(); RequestHeaders isn't a dict on purpose.
            h.request(op.method, target, body=body, headers=cast(Mapping[str, str], headers))
        except socket.timeout as exc:
            conn.close()
            raise TransportFailure("send", exc, timeout=True, reused=reused) from exc
        except (OSError, http.client.HTTPException) as exc:
            conn.close()
            raise TransportFailure("send", exc, reused=reused, stale=reused) from exc
        except BaseException:
            conn.close()  # a header or path http.client refused (ValueError), or an interrupt
            raise
        got_head = False
        try:
            resp = h.getresponse()
            got_head = True
            if 100 <= resp.status < 200:
                # http.client only skips 100 Continue; Rove sends no other 1xx to a plain request
                raise HTTPProtocolError(f"an unexpected {resp.status} answer")
            data = _read_body(resp)
        except socket.timeout as exc:
            conn.close()
            raise TransportFailure("receive", exc, timeout=True, reused=reused) from exc
        except (OSError, http.client.HTTPException, HTTPProtocolError) as exc:
            conn.close()
            # Nothing at all came back on a kept-alive connection: the server had closed it.
            stale = reused and not got_head and isinstance(exc, ConnectionError)
            raise TransportFailure("receive", exc, reused=reused, stale=stale) from exc
        except BaseException:
            conn.close()
            raise
        if resp.will_close or h.sock is None:
            conn.close()
        else:
            self._pool.give(conn)
        return Response(
            status=resp.status,
            headers=Headers(resp.getheaders()),
            body=data,
            method=op.method,
            url=endpoint.url(target),
            elapsed=time.monotonic() - started,
        )

    # ---------- with retries ----------

    def send(self, op: "Op[Any]") -> Response:
        """Send ``op`` with retries; returns a 2xx :class:`Response` or raises an error."""
        endpoint, target = self._target(op)
        timeout = max(op.timeout or 0.0, self.config.timeout)
        attempt = 0
        stale_retries = 0
        maybe_applied = False  # an earlier attempt may have done what was asked
        while True:
            try:
                response = self._exchange(op, endpoint, target, timeout)
            except TransportFailure as failure:
                if failure.stale and op.safe_to_repeat and stale_retries < 2:
                    stale_retries += 1  # a kept-alive connection the server had closed: free retry
                    maybe_applied = maybe_applied or failure.request_sent
                    continue
                delay = self.retry.after_failure(op, failure, attempt)
                if delay is None:
                    raise failure.to_error(op, endpoint.url(target)) from failure.cause
                maybe_applied = maybe_applied or failure.request_sent
                self._sleep(delay)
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
                    maybe_applied = True  # a proxy's 502/504 may come after the server acted
                self._sleep(delay)
                attempt += 1
                continue
            return response

    def call(self, op: "Op[T]") -> T:
        response = self.send(op)
        if op.parse is None:
            raise TypeError("this request has no parser; use send()")
        return op.parse(response)
