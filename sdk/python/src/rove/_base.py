"""What the sync and async clients share: configuration, request specs and the retry policy."""

from __future__ import annotations

import json
import os
import platform
import random
import ssl
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, Generic, Iterator, Mapping, Optional, TypeVar

from ._version import __version__
from ._wire import Endpoint, Headers, parse_base_url
from .errors import APIError, RoveError

__all__ = [
    "DEFAULT_BASE_URL",
    "DEFAULT_TIMEOUT",
    "DEFAULT_MAX_RETRIES",
    "Config",
    "Op",
    "Response",
    "RetryPolicy",
    "TransportFailure",
    "gone_after_retry",
    "user_agent",
    "NO_BODY",
    "RequestHeaders",
]

DEFAULT_BASE_URL = "https://api.rove.wtf/api/v1"
DEFAULT_TIMEOUT = 30.0
DEFAULT_MAX_RETRIES = 3
DEFAULT_RETRY_MAX_WAIT = 60.0
#: The server's limit on every request body.
MAX_REQUEST_BODY = 2 * 1024 * 1024

#: Environment variables read for defaults, in order.
API_KEY_ENV = ("ROVE_API_KEY", "ROVE_KEY")
BASE_URL_ENV = ("ROVE_API_URL", "ROVE_BASE_URL")


def user_agent(extra: Optional[str] = None) -> str:
    """``rove-sdk-python/1.0.0 (Python 3.12.3; Linux)``, plus your own part."""
    base = f"rove-sdk-python/{__version__} (Python {platform.python_version()}; {platform.system() or 'unknown'})"
    return f"{base} {extra.strip()}" if extra and extra.strip() else base


class RequestHeaders:
    """The headers of one request. Not a dict on purpose: its repr shows ``Authorization: Bearer
    rove_<id>_…``, because error reporters (Sentry and the like, ``traceback`` with
    ``capture_locals``) record the local variables of the frames an exception passes through, and a
    dict there would hand them the whole key."""

    __slots__ = ("_items",)

    def __init__(self, items: Optional[Mapping[str, str]] = None) -> None:
        self._items: Dict[str, str] = {}
        if items:
            self.update(items)

    def __setitem__(self, name: str, value: str) -> None:
        for existing in list(self._items):
            if existing.lower() == name.lower():
                del self._items[existing]
        self._items[name] = value

    def __getitem__(self, name: str) -> str:
        for existing, value in self._items.items():
            if existing.lower() == name.lower():
                return value
        raise KeyError(name)

    def get(self, name: str, default: Optional[str] = None) -> Optional[str]:
        try:
            return self[name]
        except KeyError:
            return default

    def update(self, other: Mapping[str, str]) -> None:
        for name, value in other.items():
            self[name] = value

    def items(self) -> "list[tuple[str, str]]":
        return list(self._items.items())

    def __iter__(self) -> "Iterator[str]":
        return iter(list(self._items))

    def __len__(self) -> int:
        return len(self._items)

    def __contains__(self, name: object) -> bool:
        return isinstance(name, str) and any(k.lower() == name.lower() for k in self._items)

    def __repr__(self) -> str:
        shown = {k: (_hide_key(v) if k.lower() == "authorization" else v) for k, v in self._items.items()}
        return f"RequestHeaders({shown!r})"

    def __reduce__(self) -> Any:
        raise TypeError("request headers hold the API key; they aren't pickled")


def _hide_key(value: str) -> str:
    scheme, _, token = value.partition(" ")
    parts = token.split("_")
    shown = f"rove_{parts[1]}_…" if len(parts) >= 3 and parts[0] == "rove" else "…"
    return f"{scheme} {shown}"


class _NoBody:
    def __repr__(self) -> str:  # pragma: no cover
        return "NO_BODY"


NO_BODY: Any = _NoBody()


@dataclass
class Config:
    # Never in a repr: error reporters and debuggers print frame locals (``self.config``...).
    api_key: str = field(repr=False)
    endpoint: Endpoint
    base_url: str
    timeout: float
    max_retries: int
    retry_max_wait: float
    user_agent: str
    ssl_context: Optional[ssl.SSLContext]
    headers: Dict[str, str] = field(default_factory=dict)
    mcp_url: Optional[str] = None

    @classmethod
    def build(
        cls,
        api_key: Optional[str],
        base_url: Optional[str],
        timeout: Optional[float],
        max_retries: Optional[int],
        retry_max_wait: Optional[float],
        user_agent_extra: Optional[str],
        ssl_context: Optional[ssl.SSLContext],
        headers: Optional[Mapping[str, str]],
        mcp_url: Optional[str],
    ) -> "Config":
        key = api_key if api_key is not None else next((os.environ[name] for name in API_KEY_ENV if os.environ.get(name)), None)
        if not key or not key.strip():
            raise RoveError(
                "No API key: pass api_key=... or set ROVE_API_KEY. Make one on play.rove.wtf: Settings -> API keys."
            )
        if not isinstance(key, str) or any(not 0x21 <= ord(ch) <= 0x7E for ch in key.strip()):
            # Never echoed: a header error would otherwise print the key.
            raise RoveError("That API key has a space, a line break or a character no key has (keys look like rove_<id>_<secret>)")
        url = base_url or next((os.environ[name] for name in BASE_URL_ENV if os.environ.get(name)), None) or DEFAULT_BASE_URL
        endpoint = parse_base_url(url)
        if not endpoint.prefix:  # a bare origin (https://api.rove.wtf): the API is under /api/v1
            endpoint = Endpoint(endpoint.scheme, endpoint.host, endpoint.port, "/api/v1")
        if timeout is not None and (not isinstance(timeout, (int, float)) or timeout <= 0):
            raise ValueError("timeout is a number of seconds above 0")
        if max_retries is not None and (not isinstance(max_retries, int) or max_retries < 0):
            raise ValueError("max_retries is an integer of 0 or more")
        extra_headers = {}
        for name, value in (headers or {}).items():
            if name.lower() in ("authorization", "host", "content-length", "connection", "transfer-encoding", "upgrade"):
                raise ValueError(f"the SDK sets the {name} header itself")
            extra_headers[name] = value
        return cls(
            api_key=key.strip(),
            endpoint=endpoint,
            base_url=endpoint.origin + endpoint.prefix,
            timeout=float(timeout) if timeout is not None else DEFAULT_TIMEOUT,
            max_retries=max_retries if max_retries is not None else DEFAULT_MAX_RETRIES,
            retry_max_wait=float(retry_max_wait) if retry_max_wait is not None else DEFAULT_RETRY_MAX_WAIT,
            user_agent=user_agent(user_agent_extra),
            ssl_context=ssl_context,
            headers=extra_headers,
            mcp_url=mcp_url,
        )

    @property
    def key_hint(self) -> str:
        """``rove_<id>_…``: the public part of the key (safe to log)."""
        parts = self.api_key.split("_")
        if len(parts) >= 3 and parts[0] == "rove":
            return f"rove_{parts[1]}_…"
        return "rove_…"

    def events_endpoint(self) -> Endpoint:
        return self.endpoint.with_scheme("wss" if self.endpoint.tls else "ws")

    def mcp_endpoint(self) -> "tuple[Endpoint, str]":
        """Where ``POST /mcp`` is: next to ``/api/v1`` on the same host, unless ``mcp_url`` says otherwise."""
        if self.mcp_url:
            ep = parse_base_url(self.mcp_url)
            return Endpoint(ep.scheme, ep.host, ep.port, ""), ep.prefix or "/mcp"
        prefix = self.endpoint.prefix
        root = prefix[: -len("/api/v1")] if prefix.endswith("/api/v1") else ""
        return Endpoint(self.endpoint.scheme, self.endpoint.host, self.endpoint.port, ""), root + "/mcp"

    def base_headers(self, auth: bool = True) -> RequestHeaders:
        out = RequestHeaders({"User-Agent": self.user_agent, "Accept": "application/json"})
        out.update(self.headers)
        if auth:
            out["Authorization"] = f"Bearer {self.api_key}"
        return out


T = TypeVar("T")


@dataclass
class Op(Generic[T]):
    """One API request: what to send, whether it's safe to repeat, and how to read the answer."""

    method: str
    path: str
    query: Optional[Mapping[str, Any]] = None
    json: Any = NO_BODY
    idempotent: Optional[bool] = None
    timeout: Optional[float] = None
    auth: bool = True
    absolute: bool = False
    headers: Optional[Mapping[str, str]] = None
    parse: Optional[Callable[["Response"], T]] = None
    endpoint: Optional[Endpoint] = None

    @property
    def safe_to_repeat(self) -> bool:
        if self.idempotent is not None:
            return self.idempotent
        return self.method in ("GET", "HEAD", "DELETE", "OPTIONS")

    def body_bytes(self) -> Optional[bytes]:
        if self.json is NO_BODY:
            return None
        try:
            data = json.dumps(self.json, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        except UnicodeEncodeError:
            # A lone surrogate (from surrogateescape decoding, or "\udcff" typed in): not UTF-8.
            raise ValueError("the request holds a lone surrogate character, which isn't UTF-8; Rove takes UTF-8 text only") from None
        if len(data) > MAX_REQUEST_BODY:
            # The server answers 413 before reading such a body and drops the connection while it is
            # still being sent, which would look like a network failure.
            raise ValueError(
                f"the request is {len(data)} bytes as JSON; the API takes at most 2 MiB "
                "(in a script, quotes, backslashes and control characters take 2 to 6 bytes each once encoded)"
            )
        return data


@dataclass
class Response:
    status: int
    headers: Headers
    body: bytes
    method: str
    url: str
    elapsed: float = 0.0

    def json(self) -> Any:
        if not self.body:
            return None
        try:
            return json.loads(self.body.decode("utf-8"))
        except ValueError:  # also UnicodeDecodeError: a web page, a captive portal, a proxy's own answer...
            kind = self.headers.get("content-type") or "no content type"
            raise APIError(
                f"{self.method} {self.url}: the server answered {self.status} with something that isn't JSON ({kind}); is base_url the Rove API?",
                status=self.status,
                body=self.body[:500].decode("utf-8", "replace"),
                headers=self.headers.to_dict(),
                method=self.method,
                url=self.url,
            ) from None

    @property
    def request_id(self) -> Optional[str]:
        return self.headers.get("x-request-id")


class TransportFailure(Exception):
    """A request that didn't get an answer. ``phase``: connect, send or receive.

    ``stale``: a kept-alive connection the server had already closed (nothing
    came back at all), the usual keep-alive race; safe requests get a free retry.
    """

    def __init__(self, phase: str, cause: BaseException, *, timeout: bool = False, reused: bool = False, stale: bool = False) -> None:
        super().__init__(f"{phase}: {cause}")
        self.phase = phase
        self.cause = cause
        self.timeout = timeout
        self.reused = reused
        self.stale = stale

    @property
    def request_sent(self) -> bool:
        """Whether the whole request may have reached the server."""
        return self.phase == "receive"

    def to_error(self, op: "Op[Any]", url: str) -> RoveError:
        from .errors import RequestTimeoutError, RoveConnectionError

        what = f"{op.method} {url}"
        reached = self.request_sent
        if self.timeout:
            text = f"{what}: no answer in time" if reached else f"{what}: couldn't connect in time"
            return RequestTimeoutError(text, may_have_reached_server=reached, cause=self.cause)
        reason = str(self.cause) or type(self.cause).__name__
        if self.phase == "connect":
            text = f"{what}: couldn't connect ({reason})"
        elif self.phase == "send":
            text = f"{what}: the connection broke while sending ({reason})"
        else:
            text = f"{what}: the connection broke before the answer ({reason})"
        return RoveConnectionError(text, may_have_reached_server=reached, cause=self.cause)


class RetryPolicy:
    """When to try a request again, and after how long.

    - 429 (any method: every bucket is checked before anything happens): after
      ``Retry-After``, unless that is longer than ``retry_max_wait``.
    - 503 ``disabled`` (any method: refused before anything happens) and other
      5xx answers (only requests that are safe to repeat): exponential backoff.
    - Connection failures before the request was completely sent (any method),
      or after it (only requests that are safe to repeat): exponential backoff.
    """

    def __init__(self, max_retries: int, retry_max_wait: float, *, base: float = 0.5, cap: float = 8.0) -> None:
        self.max_retries = max_retries
        self.retry_max_wait = retry_max_wait
        self.base = base
        self.cap = cap

    def backoff(self, attempt: int) -> float:
        delay = min(self.cap, self.base * (2 ** attempt))
        return delay * (0.5 + random.random() / 2)

    def after_error(self, op: "Op[Any]", err: APIError, attempt: int) -> Optional[float]:
        if attempt >= self.max_retries:
            return None
        if err.status == 429:
            delay = err.retry_after if err.retry_after is not None else self.backoff(attempt)
            delay = max(delay, 0.0)
            return delay if delay <= self.retry_max_wait else None
        if err.status == 503 and err.code == "disabled":
            return self.backoff(attempt)
        if err.status in (500, 502, 503, 504) and op.safe_to_repeat:
            return self.backoff(attempt)
        return None

    def after_failure(self, op: "Op[Any]", failure: TransportFailure, attempt: int) -> Optional[float]:
        if attempt >= self.max_retries:
            return None
        if isinstance(failure.cause, ssl.SSLCertVerificationError):
            return None  # trying again won't fix a certificate
        if failure.request_sent and not op.safe_to_repeat:
            return None
        return self.backoff(attempt)


def gone_after_retry(op: "Op[Any]", response: "Response", maybe_applied: bool) -> Optional["Response"]:
    """A ``DELETE`` that was repeated after an attempt that may have gone through
    answers 404: the first attempt removed it. That is the success it asked for."""
    if maybe_applied and op.method == "DELETE" and response.status == 404:
        return Response(status=204, headers=Headers(), body=b"", method=op.method, url=response.url, elapsed=response.elapsed)
    return None
