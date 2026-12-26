"""HTTP/1.1 on the wire, without I/O.

The sync and async transports (and the WebSocket handshake) share this: a
request serializer and an incremental response parser that is fed bytes as
they arrive. Only what Rove's API needs and what proxies may add: status line,
headers, ``Content-Length``, ``chunked`` and read-until-close bodies, skipped
1xx answers, and a clean hand-off of the bytes after a ``101`` head.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Dict, Iterable, Iterator, List, Mapping, Optional, Tuple
from urllib.parse import quote, urlencode, urlsplit

__all__ = [
    "HTTPProtocolError",
    "IncompleteResponse",
    "Headers",
    "ResponseHead",
    "ResponseParser",
    "Endpoint",
    "parse_base_url",
    "build_request",
    "encode_query",
]

MAX_HEAD = 64 * 1024
MAX_BODY = 64 * 1024 * 1024


class HTTPProtocolError(Exception):
    """The server's answer isn't valid HTTP/1.1."""


class IncompleteResponse(HTTPProtocolError):
    """The connection closed before the answer was complete."""

    def __init__(self, message: str, *, received_any: bool) -> None:
        super().__init__(message)
        self.received_any = received_any


class Headers:
    """Case-insensitive, multi-valued response headers."""

    __slots__ = ("_items",)

    def __init__(self, items: Iterable[Tuple[str, str]] = ()) -> None:
        self._items: List[Tuple[str, str]] = [(k.lower(), v) for k, v in items]

    def get(self, name: str, default: Optional[str] = None) -> Optional[str]:
        name = name.lower()
        values = [v for k, v in self._items if k == name]
        if not values:
            return default
        return ", ".join(values)

    def get_all(self, name: str) -> List[str]:
        name = name.lower()
        return [v for k, v in self._items if k == name]

    def __contains__(self, name: object) -> bool:
        return isinstance(name, str) and any(k == name.lower() for k, _ in self._items)

    def __iter__(self) -> Iterator[str]:
        seen = []
        for k, _ in self._items:
            if k not in seen:
                seen.append(k)
        return iter(seen)

    def items(self) -> List[Tuple[str, str]]:
        return list(self._items)

    def to_dict(self) -> Dict[str, str]:
        """Lower-case name -> value (repeated headers joined with ", ")."""
        out: Dict[str, str] = {}
        for k, v in self._items:
            out[k] = f"{out[k]}, {v}" if k in out else v
        return out

    def has_token(self, name: str, token: str) -> bool:
        """Whether a comma-separated header (Connection, Transfer-Encoding) holds ``token``."""
        token = token.lower()
        for value in self.get_all(name):
            if any(part.strip().lower() == token for part in value.split(",")):
                return True
        return False

    def __repr__(self) -> str:
        return f"Headers({self.to_dict()!r})"


@dataclass
class ResponseHead:
    version: str
    status: int
    reason: str
    headers: Headers


_STATUS_LINE = re.compile(rb"^HTTP/(\d)\.(\d) (\d{3})(?: (.*))?$")
_TOKEN = re.compile(rb"^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$")


def _parse_head(block: bytes) -> ResponseHead:
    lines = block.split(b"\r\n")
    match = _STATUS_LINE.match(lines[0])
    if not match:
        raise HTTPProtocolError(f"bad status line: {lines[0][:80]!r}")
    version = f"{int(match.group(1))}.{int(match.group(2))}"
    status = int(match.group(3))
    reason = (match.group(4) or b"").decode("latin-1")
    items: List[Tuple[str, str]] = []
    for line in lines[1:]:
        if not line:
            continue
        if line[:1] in (b" ", b"\t"):
            if not items:
                raise HTTPProtocolError("header continuation without a header")
            last_name, last_value = items[-1]
            items[-1] = (last_name, last_value + " " + line.strip().decode("latin-1"))
            continue
        raw_name, sep, raw_value = line.partition(b":")
        if not sep or not _TOKEN.match(raw_name):
            raise HTTPProtocolError(f"bad header line: {line[:80]!r}")
        items.append((raw_name.decode("ascii"), raw_value.strip().decode("latin-1")))
    return ResponseHead(version=version, status=status, reason=reason, headers=Headers(items))


class ResponseParser:
    """Incremental HTTP/1.1 response parser.

    Feed it bytes with :meth:`feed` and the connection's end with
    :meth:`feed_eof`; it is :attr:`done` once a whole response is in.
    ``upgrade=True`` stops after a ``101`` head and keeps what follows in
    :attr:`leftover` (the WebSocket's first frames).
    """

    def __init__(self, method: str, *, upgrade: bool = False, max_body: int = MAX_BODY, max_head: int = MAX_HEAD) -> None:
        self.method = method.upper()
        self.upgrade = upgrade
        self.max_body = max_body
        self.max_head = max_head
        self.head: Optional[ResponseHead] = None
        self.done = False
        self.received_any = False
        self.leftover = b""
        self._buf = bytearray()
        self._body = bytearray()
        self._mode = ""  # "length" | "chunked" | "close" | "none"
        self._remaining = 0
        self._chunk_state = "size"  # size | data | data_crlf | trailer
        self._unexpected_tail = False

    # ---------- results ----------

    @property
    def status(self) -> int:
        assert self.head is not None
        return self.head.status

    @property
    def headers(self) -> Headers:
        assert self.head is not None
        return self.head.headers

    @property
    def body(self) -> bytes:
        return bytes(self._body)

    @property
    def keep_alive(self) -> bool:
        """Whether the connection can carry another request after this answer."""
        if not self.done or self.head is None or self._mode == "close" or self._unexpected_tail:
            return False
        if self.head.status == 101:
            return False
        headers = self.head.headers
        if headers.has_token("connection", "close"):
            return False
        if self.head.version == "1.0":
            return headers.has_token("connection", "keep-alive")
        return True

    # ---------- feeding ----------

    def feed(self, data: bytes) -> None:
        if not data:
            return
        self.received_any = True
        if self.done:
            if self.head is not None and self.head.status == 101:
                self.leftover += bytes(data)
            else:
                self._unexpected_tail = True
            return
        self._buf += data
        self._advance()

    def feed_eof(self) -> None:
        if self.done:
            return
        if self.head is not None and self._mode == "close":
            self._body += self._buf
            self._buf.clear()
            self._check_size()
            self.done = True
            return
        where = "before the answer's head" if self.head is None else "in the middle of the answer"
        raise IncompleteResponse(f"the server closed the connection {where}", received_any=self.received_any)

    # ---------- internals ----------

    def _check_size(self) -> None:
        if len(self._body) > self.max_body:
            raise HTTPProtocolError(f"the answer is larger than {self.max_body} bytes")

    def _advance(self) -> None:
        while not self.done:
            if self.head is None:
                end = self._buf.find(b"\r\n\r\n")
                if end < 0:
                    if len(self._buf) > self.max_head:
                        raise HTTPProtocolError("the answer's head is too large")
                    return
                block = bytes(self._buf[:end])
                del self._buf[: end + 4]
                head = _parse_head(block)
                if 100 <= head.status < 200 and head.status != 101:
                    continue  # 100 Continue, 103 Early Hints: the real answer follows
                self.head = head
                self._start_body()
                continue
            if self._mode == "none":
                self.done = True
            elif self._mode == "length":
                take = min(self._remaining, len(self._buf))
                if take:
                    self._body += self._buf[:take]
                    del self._buf[:take]
                    self._remaining -= take
                if self._remaining == 0:
                    self.done = True
                else:
                    return
            elif self._mode == "close":
                self._body += self._buf
                self._buf.clear()
                self._check_size()
                return
            elif self._mode == "chunked":
                if not self._chunked():
                    return
        # bytes after a complete answer
        if self._buf:
            if self.head is not None and self.head.status == 101:
                self.leftover = bytes(self._buf)
            else:
                self._unexpected_tail = True
            self._buf.clear()

    def _start_body(self) -> None:
        head = self.head
        assert head is not None
        status = head.status
        if status == 101:
            self._mode = "none"
            return
        if self.method == "HEAD" or status in (204, 304):
            self._mode = "none"
            return
        headers = head.headers
        if headers.has_token("transfer-encoding", "chunked"):
            self._mode = "chunked"
            return
        lengths = headers.get_all("content-length")
        if lengths:
            values = {v.strip() for value in lengths for v in value.split(",")}
            if len(values) != 1:
                raise HTTPProtocolError("conflicting Content-Length headers")
            text = values.pop()
            if not text.isdigit():
                raise HTTPProtocolError(f"bad Content-Length: {text[:20]!r}")
            self._remaining = int(text)
            if self._remaining > self.max_body:
                raise HTTPProtocolError(f"the answer is larger than {self.max_body} bytes")
            self._mode = "length"
            return
        self._mode = "close"

    def _chunked(self) -> bool:
        """Consume chunked data; True when the body is complete."""
        while True:
            if self._chunk_state == "size":
                end = self._buf.find(b"\r\n")
                if end < 0:
                    if len(self._buf) > 4096:
                        raise HTTPProtocolError("bad chunk size line")
                    return False
                line = bytes(self._buf[:end]).split(b";", 1)[0].strip()
                del self._buf[: end + 2]
                try:
                    size = int(line, 16)
                except ValueError:
                    raise HTTPProtocolError(f"bad chunk size: {line[:20]!r}") from None
                if size < 0:
                    raise HTTPProtocolError("bad chunk size")
                if size == 0:
                    self._chunk_state = "trailer"
                    continue
                self._remaining = size
                self._chunk_state = "data"
            elif self._chunk_state == "data":
                take = min(self._remaining, len(self._buf))
                if take:
                    self._body += self._buf[:take]
                    del self._buf[:take]
                    self._remaining -= take
                    self._check_size()
                if self._remaining:
                    return False
                self._chunk_state = "data_crlf"
            elif self._chunk_state == "data_crlf":
                if len(self._buf) < 2:
                    return False
                if bytes(self._buf[:2]) != b"\r\n":
                    raise HTTPProtocolError("missing CRLF after a chunk")
                del self._buf[:2]
                self._chunk_state = "size"
            else:  # trailer lines until an empty one
                end = self._buf.find(b"\r\n")
                if end < 0:
                    if len(self._buf) > self.max_head:
                        raise HTTPProtocolError("chunked trailers too large")
                    return False
                line = bytes(self._buf[:end])
                del self._buf[: end + 2]
                if not line:
                    self.done = True
                    return True


@dataclass(frozen=True)
class Endpoint:
    """A parsed base URL: where to connect and the path prefix of every route."""

    scheme: str
    host: str
    port: int
    prefix: str

    @property
    def tls(self) -> bool:
        return self.scheme in ("https", "wss")

    @property
    def host_header(self) -> str:
        host = f"[{self.host}]" if ":" in self.host else self.host
        default = 443 if self.tls else 80
        return host if self.port == default else f"{host}:{self.port}"

    @property
    def origin(self) -> str:
        scheme = "https" if self.tls else "http"
        return f"{scheme}://{self.host_header}"

    def url(self, path: str) -> str:
        return self.origin + path

    def with_scheme(self, scheme: str) -> "Endpoint":
        return Endpoint(scheme=scheme, host=self.host, port=self.port, prefix=self.prefix)


def parse_base_url(url: str) -> Endpoint:
    """``https://api.rove.wtf/api/v1`` -> an :class:`Endpoint` (http, https, ws and wss accepted)."""
    if not isinstance(url, str) or not url.strip():
        raise ValueError("the base URL is empty")
    parts = urlsplit(url.strip())
    scheme = parts.scheme.lower()
    if scheme not in ("http", "https", "ws", "wss"):
        raise ValueError(f"the base URL must start with https:// or http://, not {url!r}")
    if not parts.hostname:
        raise ValueError(f"the base URL has no host: {url!r}")
    if parts.username or parts.password:
        raise ValueError("put no user name or password in the base URL; the API key goes in api_key")
    if parts.query or parts.fragment:
        raise ValueError("the base URL takes no query string or fragment")
    tls = scheme in ("https", "wss")
    port = parts.port or (443 if tls else 80)
    prefix = parts.path.rstrip("/")
    return Endpoint(scheme="https" if tls else "http", host=parts.hostname, port=port, prefix=prefix)


def encode_query(query: Optional[Mapping[str, object]]) -> str:
    """``{"client": 3, "after": None}`` -> ``client=3`` (None values left out, bools as true/false)."""
    if not query:
        return ""
    items = []
    for key, value in query.items():
        if value is None:
            continue
        if isinstance(value, bool):
            value = "true" if value else "false"
        elif isinstance(value, (list, tuple)):
            value = ",".join(str(v) for v in value)
        items.append((key, str(value)))
    return urlencode(items, quote_via=quote)


def build_request(method: str, target: str, host_header: str, headers: Iterable[Tuple[str, str]], body: Optional[bytes]) -> bytes:
    """Serialize one request (``target`` is the path and query)."""
    for ch in "\r\n ":
        if ch in target:
            raise ValueError("the request path holds a space or a line break")
    lines = [f"{method} {target} HTTP/1.1", f"Host: {host_header}"]
    for name, value in headers:
        if "\r" in value or "\n" in value or "\r" in name or "\n" in name:
            raise ValueError(f"header {name!r} holds a line break")
        lines.append(f"{name}: {value}")
    if body is not None:
        lines.append(f"Content-Length: {len(body)}")
    head = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1")
    return head + body if body else head
