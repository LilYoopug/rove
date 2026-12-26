"""Errors raised by the Rove SDK.

Every error the SDK raises on purpose is a :class:`RoveError`. Errors the API
answered with are :class:`APIError` subclasses, chosen by HTTP status and the
API's own ``error.code``::

    RoveError
    ├── APIError                      the server answered with an error
    │   ├── BadRequestError           400 bad_request (and other 400s)
    │   ├── AuthenticationError       401 unauthorized
    │   ├── PermissionDeniedError     403 missing_scope
    │   ├── NotFoundError             404 not_found, client_not_found, ...
    │   ├── ConflictError             409 no_clients, client_running, limit_reached
    │   │   └── SessionError          409, the key has no live session
    │   │       ├── NotLinkedError    409 not_linked
    │   │       └── SessionEndedError 409 session_ended
    │   ├── PayloadTooLargeError      413 too_large
    │   ├── RejectedError             422 rejected
    │   ├── RateLimitError            429 rate_limited (retry_after)
    │   └── ServerError               5xx (internal, not_available, disabled, proxies)
    ├── RoveConnectionError           the server couldn't be reached, or the connection broke
    │   └── RequestTimeoutError       ... because it took too long (also a RoveTimeoutError)
    ├── RoveTimeoutError              something took longer than allowed
    │   ├── RequestTimeoutError
    │   ├── JobTimeoutError           a job didn't finish in time (job attached)
    │   └── WaitTimeoutError          a client didn't reach the wanted state in time
    ├── JobError                      execute(..., raise_on_error=True) and a client didn't finish "ok"
    ├── ClientEndedError              a client ended (or failed) while waiting for it to be ready
    ├── EventStreamError              the event stream broke the WebSocket protocol
    ├── WebhookVerificationError      a webhook delivery failed its signature check
    ├── InputError                    an input helper couldn't do what it was asked in the client
    └── MCPError                      the MCP endpoint answered with a JSON-RPC error or a failed tool

Every error has ``status`` (HTTP status or None), ``code`` (the API's error code
or None), ``message`` and ``request_id`` (from an ``x-request-id`` response
header, when a proxy adds one; Rove itself sends none).
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any, Dict, List, Mapping, Optional

if TYPE_CHECKING:  # pragma: no cover
    from .models import ClientRun, Job

__all__ = [
    "RoveError",
    "APIError",
    "BadRequestError",
    "AuthenticationError",
    "PermissionDeniedError",
    "NotFoundError",
    "ConflictError",
    "SessionError",
    "NotLinkedError",
    "SessionEndedError",
    "PayloadTooLargeError",
    "RejectedError",
    "RateLimitError",
    "ServerError",
    "RoveConnectionError",
    "RoveTimeoutError",
    "RequestTimeoutError",
    "JobTimeoutError",
    "WaitTimeoutError",
    "JobError",
    "ClientEndedError",
    "EventStreamError",
    "WebhookVerificationError",
    "InputError",
    "MCPError",
]


class RoveError(Exception):
    """Base class of every error the SDK raises."""

    status: Optional[int]
    code: Optional[str]
    message: str
    request_id: Optional[str]

    def __init__(
        self,
        message: str,
        *,
        status: Optional[int] = None,
        code: Optional[str] = None,
        request_id: Optional[str] = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.status = status
        self.code = code
        self.request_id = request_id

    def __str__(self) -> str:
        parts = []
        if self.status is not None:
            parts.append(str(self.status))
        if self.code:
            parts.append(self.code)
        head = " ".join(parts)
        text = f"{head}: {self.message}" if head else self.message
        if self.request_id:
            text += f" (request id {self.request_id})"
        return text

    def __repr__(self) -> str:
        return f"{type(self).__name__}(status={self.status!r}, code={self.code!r}, message={self.message!r})"


class APIError(RoveError):
    """The API answered with an error status.

    ``body`` is the decoded JSON body (or the raw text when it isn't JSON),
    ``headers`` the response headers (lower-case names), ``method`` and
    ``url`` the request that got it.
    """

    status: int

    def __init__(
        self,
        message: str,
        *,
        status: int,
        code: Optional[str] = None,
        request_id: Optional[str] = None,
        body: Any = None,
        headers: Optional[Mapping[str, str]] = None,
        method: Optional[str] = None,
        url: Optional[str] = None,
        retry_after: Optional[float] = None,
    ) -> None:
        super().__init__(message, status=status, code=code, request_id=request_id)
        self.body = body
        self.headers: Dict[str, str] = dict(headers or {})
        self.method = method
        self.url = url
        self.retry_after = retry_after


class BadRequestError(APIError):
    """400: something in the request is wrong; ``message`` says what."""


class AuthenticationError(APIError):
    """401: no key, or not a valid one (revoked or mistyped)."""


class PermissionDeniedError(APIError):
    """403: the key lacks the scope the route needs (``scope``)."""

    @property
    def scope(self) -> Optional[str]:
        """The scope named in the message (``read``, ``control``, ``execute``, ``accounts``)."""
        for name in ("read", "control", "execute", "accounts"):
            if f'"{name}"' in self.message:
                return name
        return None


class NotFoundError(APIError):
    """404: ``not_found``, ``client_not_found``, ``account_not_found``, ``job_not_found`` or ``webhook_not_found``."""


class ConflictError(APIError):
    """409: ``no_clients``, ``client_running``, ``limit_reached`` (and the session errors below)."""


class SessionError(ConflictError):
    """409: the key's Discord account has no live Rove session.

    Open play.rove.wtf signed in with Discord to link a new one; the key keeps
    working with it.
    """


class NotLinkedError(SessionError):
    """409 ``not_linked``: no session is linked to the key's Discord account."""


class SessionEndedError(SessionError):
    """409 ``session_ended``: the linked session ended (idle). Only the first
    request after the end gets this; later ones get :class:`NotLinkedError`."""


class PayloadTooLargeError(APIError):
    """413: the script is over 1 MiB (``too_large``), or the body over 2 MiB."""


class RejectedError(APIError):
    """422 ``rejected``: Rove refused (a client cap, an expired account, a sandbox rejoin...)."""


class RateLimitError(APIError):
    """429 ``rate_limited``: wait ``retry_after`` seconds."""


class ServerError(APIError):
    """5xx: ``internal`` (500), ``not_available`` (501), ``disabled`` (503) or a proxy error."""


class RoveConnectionError(RoveError):
    """The server couldn't be reached, or the connection broke.

    ``may_have_reached_server`` is True when the request was sent completely
    before it failed, so a non-idempotent call (a launch, a run) may have
    happened; the SDK never retries those by itself.
    """

    def __init__(self, message: str, *, may_have_reached_server: bool = False, cause: Optional[BaseException] = None) -> None:
        super().__init__(message)
        self.may_have_reached_server = may_have_reached_server
        self.cause = cause


class RoveTimeoutError(RoveError):
    """Something took longer than it was allowed to."""


class RequestTimeoutError(RoveConnectionError, RoveTimeoutError):
    """An HTTP request (or the event stream's handshake) timed out."""


class JobTimeoutError(RoveTimeoutError):
    """A job was still running when the wait ended. ``job`` is its last state;
    keep waiting with ``rove.jobs.wait(err.job.id)`` (results are kept 15 minutes)."""

    def __init__(self, message: str, *, job: "Job") -> None:
        super().__init__(message)
        self.job = job


class WaitTimeoutError(RoveTimeoutError):
    """A client didn't reach the wanted state in time; ``client`` is its last state (or None)."""

    def __init__(self, message: str, *, client: Any = None) -> None:
        super().__init__(message)
        self.client = client


class JobError(RoveError):
    """A run finished but not every client returned ``ok`` (``raise_on_error=True``).

    ``job`` is the whole job and ``failures`` the runs that weren't ``ok``.
    """

    def __init__(self, job: "Job") -> None:
        failures = [run for run in job.clients if run.status != "ok"]
        self.job = job
        self.failures: List["ClientRun"] = failures
        detail = "; ".join(_describe_run(run) for run in failures[:5])
        more = f" (+{len(failures) - 5} more)" if len(failures) > 5 else ""
        super().__init__(f"{len(failures)} of {len(job.clients)} clients failed: {detail}{more}", code="job_failed")


class ClientEndedError(RoveError):
    """A client ended or failed while something waited for it; ``client`` is its last state."""

    def __init__(self, message: str, *, client: Any = None) -> None:
        super().__init__(message)
        self.client = client


def _describe_run(run: "ClientRun") -> str:
    if run.status == "error" and run.error:
        return f"client {run.client}: {run.error}"
    return f"client {run.client}: {run.status}"


class EventStreamError(RoveError):
    """The event stream's WebSocket broke the protocol (or the handshake was malformed)."""

    def __init__(self, message: str, *, close_code: Optional[int] = None) -> None:
        super().__init__(message)
        self.close_code = close_code


class WebhookVerificationError(RoveError):
    """A webhook delivery didn't pass verification (signature, timestamp or headers)."""


class InputError(RoveError):
    """An input helper ran but couldn't do what it was asked (no character, no such key...)."""

    def __init__(self, message: str, *, client: Optional[int] = None, result: Any = None) -> None:
        super().__init__(message)
        self.client = client
        self.result = result


class MCPError(RoveError):
    """The MCP endpoint answered with a JSON-RPC error, or a tool reported ``isError``."""

    def __init__(self, message: str, *, rpc_code: Optional[int] = None, data: Any = None) -> None:
        super().__init__(message)
        self.rpc_code = rpc_code
        self.data = data


_BY_STATUS = {
    400: BadRequestError,
    401: AuthenticationError,
    403: PermissionDeniedError,
    404: NotFoundError,
    409: ConflictError,
    413: PayloadTooLargeError,
    422: RejectedError,
    429: RateLimitError,
}

_BY_CODE = {
    "not_linked": NotLinkedError,
    "session_ended": SessionEndedError,
}

_REASONS = {
    400: "Bad Request",
    401: "Unauthorized",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    409: "Conflict",
    413: "Payload Too Large",
    422: "Unprocessable Entity",
    429: "Too Many Requests",
    500: "Internal Server Error",
    501: "Not Implemented",
    502: "Bad Gateway",
    503: "Service Unavailable",
    504: "Gateway Timeout",
}


def _parse_retry_after(value: Optional[str]) -> Optional[float]:
    if value is None:
        return None
    value = value.strip()
    try:
        seconds = float(value)
    except ValueError:
        return None  # an HTTP date: Rove only sends whole seconds
    return max(0.0, seconds)


def error_from_response(
    status: int,
    headers: Mapping[str, str],
    body: bytes,
    *,
    method: Optional[str] = None,
    url: Optional[str] = None,
) -> APIError:
    """Build the right :class:`APIError` subclass for an error answer.

    ``headers`` must have lower-case names. Works for Rove's JSON errors
    (``{"error": {"code", "message", "retry_after"?}}``) and for the plain or
    empty answers some routes give (405, the trailing-slash 404, the body
    limit's 413, a malformed query string's 400, proxies' 502/504).
    """
    decoded: Any = None
    code: Optional[str] = None
    message: Optional[str] = None
    retry_after = _parse_retry_after(headers.get("retry-after"))
    text = body.decode("utf-8", errors="replace") if body else ""
    if text:
        try:
            decoded = json.loads(text)
        except ValueError:
            decoded = text
    if isinstance(decoded, dict) and isinstance(decoded.get("error"), dict):
        err = decoded["error"]
        if isinstance(err.get("code"), str):
            code = err["code"]
        if isinstance(err.get("message"), str):
            message = err["message"]
        if retry_after is None and isinstance(err.get("retry_after"), (int, float)) and not isinstance(err.get("retry_after"), bool):
            retry_after = float(err["retry_after"])
    elif isinstance(decoded, str) and decoded.strip():
        message = decoded.strip()[:500]
    if 300 <= status < 400:
        # Never followed (the key would go along): http:// behind TLS answers 301/308, for one.
        where = headers.get("location")
        message = f"the server redirected ({status}) to {where or 'another address'}; set base_url to the API's own address (https://...)"
    if not message:
        message = _REASONS.get(status, f"HTTP {status}")
        if status == 405 and headers.get("allow"):
            message += f" (allowed: {headers['allow']})"
    cls = _BY_CODE.get(code or "") or _BY_STATUS.get(status)
    if cls is None:
        cls = ServerError if status >= 500 else APIError
    return cls(
        message,
        status=status,
        code=code,
        request_id=headers.get("x-request-id"),
        body=decoded,
        headers=headers,
        method=method,
        url=url,
        retry_after=retry_after,
    )
