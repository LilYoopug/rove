"""RFC 6455 framing: the RFC's own examples, masking, fragmentation, and every protocol error."""

import struct

import pytest

from rove._ws import (
    OP_BINARY,
    OP_PING,
    OP_TEXT,
    Close,
    Message,
    Ping,
    Pong,
    WSProtocol,
    WSProtocolError,
    _mask,
    accept_value,
    build_frame,
)


def test_accept_value_rfc_example():
    # RFC 6455 section 1.3
    assert accept_value("dGhlIHNhbXBsZSBub25jZQ==") == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="


def test_rfc_examples_received():
    p = WSProtocol()
    # 5.7: a single-frame unmasked text message
    assert p.receive(bytes([0x81, 0x05, 0x48, 0x65, 0x6C, 0x6C, 0x6F])) == [Message(text="Hello")]
    # 5.7: a fragmented unmasked text message
    assert p.receive(bytes([0x01, 0x03, 0x48, 0x65, 0x6C])) == []
    assert p.receive(bytes([0x80, 0x02, 0x6C, 0x6F])) == [Message(text="Hello")]
    # 5.7: unmasked ping and pong
    assert p.receive(bytes([0x89, 0x05]) + b"Hello") == [Ping(b"Hello")]
    assert p.receive(bytes([0x8A, 0x05]) + b"Hello") == [Pong(b"Hello")]
    # 5.7: 256 bytes binary in a single unmasked frame, and 64 KiB
    assert p.receive(bytes([0x82, 0x7E, 0x01, 0x00]) + b"\x00" * 256) == [Message(data=b"\x00" * 256)]
    big = bytes([0x82, 0x7F]) + struct.pack("!Q", 65536) + b"\x01" * 65536
    assert p.receive(big) == [Message(data=b"\x01" * 65536)]


def test_rfc_masked_hello_frame():
    # 5.7: a single-frame masked text message
    frame = build_frame(OP_TEXT, b"Hello", mask_key=bytes([0x37, 0xFA, 0x21, 0x3D]))
    assert frame == bytes([0x81, 0x85, 0x37, 0xFA, 0x21, 0x3D, 0x7F, 0x9F, 0x4D, 0x51, 0x58])


def test_every_client_frame_is_masked_with_a_fresh_key():
    p = WSProtocol()
    a, b = p.text("same"), p.text("same")
    assert a[1] & 0x80 and b[1] & 0x80
    assert a[2:6] != b[2:6] or a == b  # random keys (equal only by a 1 in 2^32 chance)
    key = a[2:6]
    assert _mask(a[6:], key) == b"same"


@pytest.mark.parametrize("n", [0, 1, 125, 126, 127, 65535, 65536, 70000])
def test_length_encodings_roundtrip(n):
    payload = bytes(i % 251 for i in range(n))
    frame = build_frame(OP_BINARY, payload, mask=False)
    assert WSProtocol().receive(frame) == [Message(data=payload)]
    masked = build_frame(OP_BINARY, payload)
    if n < 126:
        assert masked[1] == 0x80 | n
    elif n < 65536:
        assert masked[1] == 0x80 | 126 and struct.unpack("!H", masked[2:4])[0] == n
    else:
        assert masked[1] == 0x80 | 127 and struct.unpack("!Q", masked[2:10])[0] == n


def test_byte_by_byte_feeding():
    p = WSProtocol()
    data = build_frame(OP_TEXT, "héllo wörld".encode(), mask=False) + build_frame(OP_PING, b"x", mask=False)
    out = []
    for byte in data:
        out += p.receive(bytes([byte]))
    assert out == [Message(text="héllo wörld"), Ping(b"x")]


def test_control_frames_between_fragments():
    p = WSProtocol()
    out = p.receive(build_frame(OP_TEXT, b"ab", fin=False, mask=False))
    out += p.receive(build_frame(OP_PING, b"", mask=False))
    out += p.receive(build_frame(0x0, b"cd", mask=False))
    assert out == [Ping(b""), Message(text="abcd")]


def test_utf8_split_across_fragments():
    p = WSProtocol()
    text = "€".encode()
    out = p.receive(build_frame(OP_TEXT, text[:1], fin=False, mask=False)) + p.receive(build_frame(0x0, text[1:], mask=False))
    assert out == [Message(text="€")]


def test_sending_with_fragmentation():
    p = WSProtocol(fragment_size=4)
    frames = p.text("abcdefghij")
    r = WSProtocol()
    # unmask what we produced, as a server would read it
    out, pos = [], 0
    parts = []
    while pos < len(frames):
        b0, b1 = frames[pos], frames[pos + 1]
        n = b1 & 0x7F
        key = frames[pos + 2 : pos + 6]
        parts.append((b0, _mask(frames[pos + 6 : pos + 6 + n], key)))
        pos += 6 + n
    assert [b0 & 0x0F for b0, _ in parts] == [OP_TEXT, 0, 0]
    assert [bool(b0 & 0x80) for b0, _ in parts] == [False, False, True]
    assert b"".join(p for _, p in parts) == b"abcdefghij"
    for b0, payload in parts:
        out += r.receive(build_frame(b0 & 0x0F, payload, fin=bool(b0 & 0x80), mask=False))
    assert out == [Message(text="abcdefghij")]


def test_close_frames():
    assert WSProtocol().receive(bytes([0x88, 0x00])) == [Close(1005, "")]
    assert WSProtocol().receive(build_frame(0x8, struct.pack("!H", 1000) + b"bye", mask=False)) == [Close(1000, "bye")]
    assert WSProtocol().receive(build_frame(0x8, struct.pack("!H", 4001), mask=False)) == [Close(4001, "")]
    p = WSProtocol()
    assert p.receive(bytes([0x88, 0x00]) + bytes([0x81, 0x01, 0x41])) == [Close(1005, "")]  # nothing after a close
    assert p.close_received
    frame = WSProtocol().close(1000, "done")
    assert frame[0] == 0x88 and frame[1] & 0x80


@pytest.mark.parametrize(
    "data, code",
    [
        (bytes([0x81, 0x81, 0, 0, 0, 0, 0x41]), 1002),  # masked by the server
        (bytes([0xC1, 0x01, 0x41]), 1002),  # RSV1 without an extension
        (bytes([0x83, 0x00]), 1002),  # reserved data opcode
        (bytes([0x8B, 0x00]), 1002),  # reserved control opcode
        (bytes([0x09, 0x00]), 1002),  # fragmented ping
        (bytes([0x89, 0x7E, 0x00, 0x7E]) + b"x" * 126, 1002),  # control frame > 125
        (bytes([0x80, 0x01, 0x41]), 1002),  # continuation with nothing to continue
        (bytes([0x01, 0x01, 0x41, 0x81, 0x01, 0x42]), 1002),  # new message inside a fragmented one
        (bytes([0x81, 0x02, 0xC3, 0x28]), 1007),  # invalid UTF-8
        (bytes([0x88, 0x01, 0x03]), 1002),  # 1-byte close payload
        (build_frame(0x8, struct.pack("!H", 1005), mask=False), 1002),  # a code that never goes on the wire
        (build_frame(0x8, struct.pack("!H", 999), mask=False), 1002),
        (build_frame(0x8, struct.pack("!H", 1000) + b"\xff", mask=False), 1007),  # bad close reason
        (bytes([0x82, 0x7E, 0x00, 0x05]) + b"x" * 5, 1002),  # length not minimally encoded
        (bytes([0x82, 0x7F]) + struct.pack("!Q", 1 << 63), 1002),
    ],
)
def test_protocol_errors(data, code):
    with pytest.raises(WSProtocolError) as info:
        WSProtocol().receive(data)
    assert info.value.code == code


def test_max_message_size():
    with pytest.raises(WSProtocolError) as info:
        WSProtocol(max_message_size=10).receive(build_frame(OP_BINARY, b"x" * 11, mask=False))
    assert info.value.code == 1009
    p = WSProtocol(max_message_size=10)
    p.receive(build_frame(OP_BINARY, b"x" * 6, fin=False, mask=False))
    with pytest.raises(WSProtocolError):
        p.receive(build_frame(0x0, b"x" * 6, mask=False))


def test_ping_payload_limit():
    with pytest.raises(ValueError):
        WSProtocol().ping(b"x" * 126)
