"""A small RFC 6455 WebSocket client (no dependencies), sync and asyncio.

:class:`WSProtocol` is the protocol without I/O: it turns received bytes into
messages, pings, pongs and closes (reassembling fragments, checking masking,
RSV bits, opcodes, control-frame rules and UTF-8), and builds masked frames
to send. :class:`SyncWebSocket` and :class:`AsyncWebSocket` drive it over a
socket (TLS with SNI and certificate checks for ``wss``) or asyncio streams,
answer pings, and run the closing handshake.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import os
import socket
import ssl
import struct
import threading
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, List, Mapping, Optional, Tuple, Union

from ._wire import Endpoint, Headers, ResponseParser, build_request

if TYPE_CHECKING:  # pragma: no cover
    from ._base import RequestHeaders

#: Request headers: a mapping, or the SDK's own RequestHeaders (which keeps the key out of reprs).
HeaderSource = Union[Mapping[str, str], "RequestHeaders"]

__all__ = [
    "WSProtocol",
    "WSProtocolError",
    "WSClosed",
    "HandshakeRefused",
    "Message",
    "Ping",
    "Pong",
    "Close",
    "SyncWebSocket",
    "AsyncWebSocket",
    "OP_CONT",
    "OP_TEXT",
    "OP_BINARY",
    "OP_CLOSE",
    "OP_PING",
    "OP_PONG",
]

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
OP_CONT, OP_TEXT, OP_BINARY, OP_CLOSE, OP_PING, OP_PONG = 0x0, 0x1, 0x2, 0x8, 0x9, 0xA
_DATA_OPS = (OP_TEXT, OP_BINARY)
_CONTROL_OPS = (OP_CLOSE, OP_PING, OP_PONG)
DEFAULT_MAX_MESSAGE = 64 * 1024 * 1024

# Close codes a peer may send (RFC 6455 7.4.1 / IANA registry); 1005, 1006 and 1015 never go on the wire.
_VALID_CLOSE = {1000, 1001, 1002, 1003, 1007, 1008, 1009, 1010, 1011, 1012, 1013, 1014}


class WSProtocolError(Exception):
    """The peer broke the protocol; ``code`` is the close code to answer with."""

    def __init__(self, code: int, message: str) -> None:
        super().__init__(message)
        self.code = code


class WSClosed(Exception):
    """The connection is closed (``code`` 1005: closed without a code; 1006: dropped)."""

    def __init__(self, code: int = 1006, reason: str = "") -> None:
        super().__init__(f"WebSocket closed ({code}{': ' + reason if reason else ''})")
        self.code = code
        self.reason = reason


class HandshakeRefused(Exception):
    """The server answered the upgrade with something other than 101."""

    def __init__(self, status: int, headers: Headers, body: bytes) -> None:
        super().__init__(f"the server refused the WebSocket with HTTP {status}")
        self.status = status
        self.headers = headers
        self.body = body


@dataclass
class Message:
    """A complete data message: ``text`` for text frames, ``data`` for binary."""

    text: Optional[str] = None
    data: Optional[bytes] = None

    @property
    def is_text(self) -> bool:
        return self.text is not None


@dataclass
class Ping:
    payload: bytes


@dataclass
class Pong:
    payload: bytes


@dataclass
class Close:
    code: int  # 1005 when the frame carried no code
    reason: str


WSEvent = Union[Message, Ping, Pong, Close]


def _mask(payload: bytes, key: bytes) -> bytes:
    if not payload:
        return payload
    n = len(payload)
    repeated = (key * (n // 4 + 1))[:n]
    return (int.from_bytes(payload, "little") ^ int.from_bytes(repeated, "little")).to_bytes(n, "little")


def build_frame(opcode: int, payload: bytes, *, fin: bool = True, mask: bool = True, mask_key: Optional[bytes] = None) -> bytes:
    """One frame. Client frames are masked with a fresh random key (RFC 6455 5.3)."""
    head = bytearray()
    head.append((0x80 if fin else 0) | (opcode & 0x0F))
    n = len(payload)
    bit = 0x80 if mask else 0
    if n < 126:
        head.append(bit | n)
    elif n < 65536:
        head.append(bit | 126)
        head += struct.pack("!H", n)
    else:
        head.append(bit | 127)
        head += struct.pack("!Q", n)
    if not mask:
        return bytes(head) + payload
    key = mask_key if mask_key is not None else os.urandom(4)
    return bytes(head) + key + _mask(payload, key)


class WSProtocol:
    """The WebSocket protocol for the client side, without I/O."""

    def __init__(self, *, max_message_size: int = DEFAULT_MAX_MESSAGE, fragment_size: Optional[int] = None) -> None:
        self.max_message_size = max_message_size
        self.fragment_size = fragment_size
        self._buf = bytearray()
        self._frag_op: Optional[int] = None
        self._frag: List[bytes] = []
        self._frag_len = 0
        self.close_sent = False
        self.close_received = False

    # ---------- receiving ----------

    def receive(self, data: bytes) -> List[WSEvent]:
        """Feed received bytes; returns the complete events they finish."""
        if data:
            self._buf += data
        events: List[WSEvent] = []
        while True:
            frame = self._next_frame()
            if frame is None:
                return events
            fin, opcode, payload = frame
            event = self._handle(fin, opcode, payload)
            if event is not None:
                events.append(event)
                if isinstance(event, Close):
                    self._buf.clear()
                    return events

    def _next_frame(self) -> Optional[Tuple[bool, int, bytes]]:
        buf = self._buf
        if len(buf) < 2:
            return None
        b0, b1 = buf[0], buf[1]
        fin = bool(b0 & 0x80)
        if b0 & 0x70:
            raise WSProtocolError(1002, "a frame has reserved bits set (no extension was agreed)")
        opcode = b0 & 0x0F
        if b1 & 0x80:
            raise WSProtocolError(1002, "the server masked a frame")
        n = b1 & 0x7F
        pos = 2
        if n == 126:
            if len(buf) < 4:
                return None
            n = struct.unpack_from("!H", buf, 2)[0]
            pos = 4
            if n < 126:
                raise WSProtocolError(1002, "a frame length wasn't minimally encoded")
        elif n == 127:
            if len(buf) < 10:
                return None
            n = struct.unpack_from("!Q", buf, 2)[0]
            pos = 10
            if n >> 63:
                raise WSProtocolError(1002, "a frame length has its top bit set")
            if n < 65536:
                raise WSProtocolError(1002, "a frame length wasn't minimally encoded")
        if opcode in _CONTROL_OPS:
            if n > 125:
                raise WSProtocolError(1002, "a control frame is longer than 125 bytes")
            if not fin:
                raise WSProtocolError(1002, "a control frame is fragmented")
        elif opcode not in (OP_CONT, OP_TEXT, OP_BINARY):
            raise WSProtocolError(1002, f"unknown opcode {opcode:#x}")
        if n > self.max_message_size or self._frag_len + n > self.max_message_size:
            raise WSProtocolError(1009, f"a message is larger than {self.max_message_size} bytes")
        if len(buf) < pos + n:
            return None
        payload = bytes(buf[pos : pos + n])
        del buf[: pos + n]
        return fin, opcode, payload

    def _handle(self, fin: bool, opcode: int, payload: bytes) -> Optional[WSEvent]:
        if opcode == OP_PING:
            return Ping(payload)
        if opcode == OP_PONG:
            return Pong(payload)
        if opcode == OP_CLOSE:
            self.close_received = True
            if not payload:
                return Close(1005, "")
            if len(payload) == 1:
                raise WSProtocolError(1002, "a close frame has a 1-byte payload")
            code = struct.unpack("!H", payload[:2])[0]
            if code not in _VALID_CLOSE and not 3000 <= code <= 4999:
                raise WSProtocolError(1002, f"invalid close code {code}")
            try:
                reason = payload[2:].decode("utf-8")
            except UnicodeDecodeError:
                raise WSProtocolError(1007, "a close reason isn't valid UTF-8") from None
            return Close(code, reason)
        if opcode == OP_CONT:
            if self._frag_op is None:
                raise WSProtocolError(1002, "a continuation frame without a message to continue")
            self._frag.append(payload)
            self._frag_len += len(payload)
            if not fin:
                return None
            op, data = self._frag_op, b"".join(self._frag)
            self._frag_op, self._frag, self._frag_len = None, [], 0
            return self._message(op, data)
        # a new text or binary message
        if self._frag_op is not None:
            raise WSProtocolError(1002, "a new message started inside a fragmented one")
        if not fin:
            self._frag_op, self._frag, self._frag_len = opcode, [payload], len(payload)
            return None
        return self._message(opcode, payload)

    @staticmethod
    def _message(opcode: int, data: bytes) -> Message:
        if opcode == OP_TEXT:
            try:
                return Message(text=data.decode("utf-8"))
            except UnicodeDecodeError:
                raise WSProtocolError(1007, "a text message isn't valid UTF-8") from None
        return Message(data=data)

    # ---------- sending ----------

    def _frames(self, opcode: int, payload: bytes) -> bytes:
        size = self.fragment_size
        if not size or len(payload) <= size:
            return build_frame(opcode, payload)
        out = []
        for i in range(0, len(payload), size):
            part = payload[i : i + size]
            out.append(build_frame(opcode if i == 0 else OP_CONT, part, fin=i + size >= len(payload)))
        return b"".join(out)

    def text(self, text: str) -> bytes:
        return self._frames(OP_TEXT, text.encode("utf-8"))

    def binary(self, data: bytes) -> bytes:
        return self._frames(OP_BINARY, bytes(data))

    def ping(self, payload: bytes = b"") -> bytes:
        if len(payload) > 125:
            raise ValueError("a ping payload is at most 125 bytes")
        return build_frame(OP_PING, payload)

    def pong(self, payload: bytes = b"") -> bytes:
        return build_frame(OP_PONG, payload[:125])

    def close(self, code: Optional[int] = 1000, reason: str = "") -> bytes:
        self.close_sent = True
        if code is None or code == 1005:
            return build_frame(OP_CLOSE, b"")
        data = struct.pack("!H", code) + reason.encode("utf-8")[:123]
        return build_frame(OP_CLOSE, data)


def handshake(endpoint: Endpoint, target: str, headers: HeaderSource) -> Tuple[bytes, str]:
    """The upgrade request and the ``Sec-WebSocket-Key`` it carries."""
    key = base64.b64encode(os.urandom(16)).decode("ascii")
    items = [
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Key", key),
        ("Sec-WebSocket-Version", "13"),
    ]
    items += [(k, v) for k, v in headers.items()]
    return build_request("GET", target, endpoint.host_header, items, None), key


def accept_value(key: str) -> str:
    return base64.b64encode(hashlib.sha1((key + GUID).encode("ascii")).digest()).decode("ascii")


def check_upgrade(parser: ResponseParser, key: str) -> None:
    """Raise unless the parsed answer is a valid 101 for ``key``."""
    headers = parser.headers
    if parser.status != 101:
        raise HandshakeRefused(parser.status, headers, parser.body)
    if (headers.get("upgrade") or "").lower() != "websocket":
        raise WSProtocolError(1002, "the server's 101 lacks Upgrade: websocket")
    if not headers.has_token("connection", "upgrade"):
        raise WSProtocolError(1002, "the server's 101 lacks Connection: upgrade")
    if headers.get("sec-websocket-accept") != accept_value(key):
        raise WSProtocolError(1002, "the server's Sec-WebSocket-Accept doesn't match")
    if headers.get("sec-websocket-extensions"):
        raise WSProtocolError(1002, "the server chose an extension that wasn't offered")
    if headers.get("sec-websocket-protocol"):
        raise WSProtocolError(1002, "the server chose a subprotocol that wasn't offered")


class SyncWebSocket:
    """A connected client WebSocket over a blocking socket.

    One thread reads with :meth:`recv`; :meth:`send_text`, :meth:`ping` and
    :meth:`close` may be called from any thread.
    """

    def __init__(self, sock: socket.socket, protocol: WSProtocol, leftover: bytes = b"", response_headers: Optional[Headers] = None) -> None:
        self.sock = sock
        self.protocol = protocol
        self.response_headers = response_headers or Headers()
        self._pending: List[WSEvent] = protocol.receive(leftover) if leftover else []
        self._send_lock = threading.Lock()
        self._closed = False
        self._reading = False
        self._close_seen = threading.Event()
        self.close_code: Optional[int] = None
        self.close_reason = ""
        self.last_received = time.monotonic()

    @classmethod
    def connect(
        cls,
        endpoint: Endpoint,
        target: str,
        headers: HeaderSource,
        *,
        timeout: float,
        ssl_context: Optional[ssl.SSLContext] = None,
        max_message_size: int = DEFAULT_MAX_MESSAGE,
        fragment_size: Optional[int] = None,
    ) -> "SyncWebSocket":
        from ._transport import open_socket

        sock = open_socket(endpoint, timeout, ssl_context)
        try:
            data, key = handshake(endpoint, target, headers)
            sock.settimeout(timeout)
            sock.sendall(data)
            del data  # it holds the key in clear; error reporters record frame locals
            parser = ResponseParser("GET", upgrade=True)
            while not parser.done:
                chunk = sock.recv(65536)
                if not chunk:
                    parser.feed_eof()
                    break
                parser.feed(chunk)
            check_upgrade(parser, key)
        except BaseException:
            sock.close()
            raise
        return cls(sock, WSProtocol(max_message_size=max_message_size, fragment_size=fragment_size), parser.leftover, parser.headers)

    @property
    def closed(self) -> bool:
        return self._closed

    def _send(self, data: bytes) -> None:
        with self._send_lock:
            if self._closed:
                raise WSClosed(self.close_code or 1006, self.close_reason)
            try:
                self.sock.sendall(data)
            except OSError as exc:
                self._abort(1006, str(exc))
                raise WSClosed(1006, str(exc)) from exc

    def send_text(self, text: str) -> None:
        self._send(self.protocol.text(text))

    def send_binary(self, data: bytes) -> None:
        self._send(self.protocol.binary(data))

    def ping(self, payload: bytes = b"") -> None:
        self._send(self.protocol.ping(payload))

    def recv(self, timeout: Optional[float] = None) -> Optional[Message]:
        """The next data message; None when ``timeout`` passes first. Raises :class:`WSClosed` at the end."""
        deadline = None if timeout is None else time.monotonic() + timeout
        self._reading = True
        try:
            while True:
                while self._pending:
                    event = self._pending.pop(0)
                    result = self._on_event(event)
                    if result is not None:
                        return result
                if self._closed:
                    raise WSClosed(self.close_code or 1006, self.close_reason)
                if deadline is not None:
                    left = deadline - time.monotonic()
                    if left <= 0:
                        return None
                    self.sock.settimeout(left)
                else:
                    self.sock.settimeout(None)
                try:
                    chunk = self.sock.recv(65536)
                except socket.timeout:
                    return None
                except OSError as exc:
                    self._abort(1006, str(exc) if not self._closed else self.close_reason)
                    continue
                if not chunk:
                    self._abort(self.close_code or 1006, self.close_reason)
                    continue
                self.last_received = time.monotonic()
                try:
                    self._pending.extend(self.protocol.receive(chunk))
                except WSProtocolError as exc:
                    self._fail(exc)
        finally:
            self._reading = False

    def _on_event(self, event: WSEvent) -> Optional[Message]:
        if isinstance(event, Message):
            return event
        if isinstance(event, Ping):
            try:
                self._send(self.protocol.pong(event.payload))
            except WSClosed:
                pass
            return None
        if isinstance(event, Close):
            self.close_code, self.close_reason = event.code, event.reason
            if not self.protocol.close_sent:
                try:
                    with self._send_lock:
                        self.sock.sendall(self.protocol.close(None if event.code == 1005 else event.code))
                except OSError:
                    pass
            self._close_seen.set()
            self._abort(event.code, event.reason)
        return None

    def _fail(self, exc: WSProtocolError) -> None:
        try:
            with self._send_lock:
                self.sock.sendall(self.protocol.close(exc.code, str(exc)[:100]))
        except OSError:
            pass
        self._abort(exc.code, str(exc))
        from .errors import EventStreamError

        raise EventStreamError(f"WebSocket protocol error: {exc}", close_code=exc.code)

    def _abort(self, code: int, reason: str) -> None:
        if self.close_code is None:
            self.close_code, self.close_reason = code, reason
        if self._closed:
            return
        self._closed = True
        self._close_seen.set()
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        try:
            self.sock.close()
        except OSError:  # pragma: no cover
            pass

    def close(self, code: int = 1000, reason: str = "", timeout: float = 2.0) -> None:
        """The closing handshake: send a Close, wait for the server's (or EOF), then close the socket."""
        if self._closed:
            return
        if not self.protocol.close_sent:
            try:
                with self._send_lock:
                    self.sock.sendall(self.protocol.close(code, reason))
            except OSError:
                self._abort(1006, "")
                return
        if self._reading:
            # Another thread is in recv(): it sees the answer and closes.
            if not self._close_seen.wait(timeout):
                self._abort(self.close_code or 1006, self.close_reason)
            return
        deadline = time.monotonic() + timeout
        try:
            while not self._closed and time.monotonic() < deadline:
                try:
                    self.recv(max(0.01, deadline - time.monotonic()))
                except Exception:
                    break
        finally:
            self._abort(self.close_code or 1006, self.close_reason)


class AsyncWebSocket:
    """A connected client WebSocket over asyncio streams (one reader task at a time)."""

    def __init__(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        protocol: WSProtocol,
        leftover: bytes = b"",
        response_headers: Optional[Headers] = None,
    ) -> None:
        self.reader = reader
        self.writer = writer
        self.protocol = protocol
        self.response_headers = response_headers or Headers()
        self._pending: List[WSEvent] = protocol.receive(leftover) if leftover else []
        self._send_lock = asyncio.Lock()
        self._closed = False
        self._reading = False
        self._close_seen = asyncio.Event()
        self.close_code: Optional[int] = None
        self.close_reason = ""
        self.last_received = time.monotonic()

    @classmethod
    async def connect(
        cls,
        endpoint: Endpoint,
        target: str,
        headers: HeaderSource,
        *,
        timeout: float,
        ssl_context: Optional[ssl.SSLContext] = None,
        max_message_size: int = DEFAULT_MAX_MESSAGE,
        fragment_size: Optional[int] = None,
    ) -> "AsyncWebSocket":
        from ._async_transport import open_stream

        reader, writer = await open_stream(endpoint, timeout, ssl_context)
        try:
            data, key = handshake(endpoint, target, headers)
            writer.write(data)
            del data  # it holds the key in clear; error reporters record frame locals
            await asyncio.wait_for(writer.drain(), timeout)
            parser = ResponseParser("GET", upgrade=True)
            deadline = time.monotonic() + timeout
            while not parser.done:
                left = deadline - time.monotonic()
                if left <= 0:
                    raise asyncio.TimeoutError()
                chunk = await asyncio.wait_for(reader.read(65536), left)
                if not chunk:
                    parser.feed_eof()
                    break
                parser.feed(chunk)
            check_upgrade(parser, key)
        except BaseException:
            writer.close()
            raise
        return cls(reader, writer, WSProtocol(max_message_size=max_message_size, fragment_size=fragment_size), parser.leftover, parser.headers)

    @property
    def closed(self) -> bool:
        return self._closed

    async def _send(self, data: bytes) -> None:
        async with self._send_lock:
            if self._closed:
                raise WSClosed(self.close_code or 1006, self.close_reason)
            try:
                self.writer.write(data)
                await asyncio.wait_for(self.writer.drain(), 10.0)
            except (OSError, ConnectionError, asyncio.TimeoutError) as exc:
                self._abort(1006, str(exc))
                raise WSClosed(1006, str(exc)) from exc

    async def send_text(self, text: str) -> None:
        await self._send(self.protocol.text(text))

    async def send_binary(self, data: bytes) -> None:
        await self._send(self.protocol.binary(data))

    async def ping(self, payload: bytes = b"") -> None:
        await self._send(self.protocol.ping(payload))

    async def recv(self, timeout: Optional[float] = None) -> Optional[Message]:
        deadline = None if timeout is None else time.monotonic() + timeout
        self._reading = True
        try:
            while True:
                while self._pending:
                    event = self._pending.pop(0)
                    result = await self._on_event(event)
                    if result is not None:
                        return result
                if self._closed:
                    raise WSClosed(self.close_code or 1006, self.close_reason)
                try:
                    if deadline is None:
                        chunk = await self.reader.read(65536)
                    else:
                        left = deadline - time.monotonic()
                        if left <= 0:
                            return None
                        chunk = await asyncio.wait_for(self.reader.read(65536), left)
                except asyncio.TimeoutError:
                    return None
                except (OSError, ConnectionError) as exc:
                    self._abort(1006, str(exc))
                    continue
                if not chunk:
                    self._abort(self.close_code or 1006, self.close_reason)
                    continue
                self.last_received = time.monotonic()
                try:
                    self._pending.extend(self.protocol.receive(chunk))
                except WSProtocolError as exc:
                    await self._fail(exc)
        finally:
            self._reading = False

    async def _on_event(self, event: WSEvent) -> Optional[Message]:
        if isinstance(event, Message):
            return event
        if isinstance(event, Ping):
            try:
                await self._send(self.protocol.pong(event.payload))
            except WSClosed:
                pass
            return None
        if isinstance(event, Close):
            self.close_code, self.close_reason = event.code, event.reason
            if not self.protocol.close_sent:
                try:
                    self.writer.write(self.protocol.close(None if event.code == 1005 else event.code))
                    await asyncio.wait_for(self.writer.drain(), 2.0)
                except Exception:
                    pass
            self._close_seen.set()
            self._abort(event.code, event.reason)
        return None

    async def _fail(self, exc: WSProtocolError) -> None:
        try:
            self.writer.write(self.protocol.close(exc.code, str(exc)[:100]))
            await asyncio.wait_for(self.writer.drain(), 2.0)
        except Exception:
            pass
        self._abort(exc.code, str(exc))
        from .errors import EventStreamError

        raise EventStreamError(f"WebSocket protocol error: {exc}", close_code=exc.code)

    def _abort(self, code: int, reason: str) -> None:
        if self.close_code is None:
            self.close_code, self.close_reason = code, reason
        if self._closed:
            return
        self._closed = True
        self._close_seen.set()
        try:
            self.writer.close()
        except Exception:  # pragma: no cover
            pass

    async def close(self, code: int = 1000, reason: str = "", timeout: float = 2.0) -> None:
        if self._closed:
            return
        if not self.protocol.close_sent:
            try:
                async with self._send_lock:
                    self.writer.write(self.protocol.close(code, reason))
                    await asyncio.wait_for(self.writer.drain(), timeout)
            except Exception:
                self._abort(1006, "")
                return
        if self._reading:
            try:
                await asyncio.wait_for(self._close_seen.wait(), timeout)
            except asyncio.TimeoutError:
                self._abort(self.close_code or 1006, self.close_reason)
            return
        deadline = time.monotonic() + timeout
        try:
            while not self._closed and time.monotonic() < deadline:
                try:
                    await self.recv(max(0.01, deadline - time.monotonic()))
                except Exception:
                    break
        finally:
            self._abort(self.close_code or 1006, self.close_reason)
            try:
                await asyncio.wait_for(self.writer.wait_closed(), 1.0)
            except Exception:
                pass

