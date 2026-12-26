import pytest

from rove._wire import (
    HTTPProtocolError,
    IncompleteResponse,
    ResponseParser,
    build_request,
    encode_query,
    parse_base_url,
)


def feed_all(parser, data, chunk=1):
    for i in range(0, len(data), chunk):
        parser.feed(data[i : i + chunk])
    return parser


@pytest.mark.parametrize("chunk", [1, 3, 7, 1000])
def test_content_length_in_any_chunking(chunk):
    raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"a\": true}"
    p = feed_all(ResponseParser("GET"), raw, chunk)
    assert p.done and p.status == 200 and p.body == b'{"a": true}'
    assert p.headers.get("content-type") == "application/json"
    assert p.keep_alive


def test_chunked_with_extensions_and_trailers():
    raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: yes\r\n\r\n"
    for chunk in (1, 2, 5, 100):
        p = feed_all(ResponseParser("GET"), raw, chunk)
        assert p.done and p.body == b"Wikipedia" and p.keep_alive


def test_close_delimited_body_needs_eof():
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.1 200 OK\r\n\r\nhello ")
    p.feed(b"world")
    assert not p.done
    p.feed_eof()
    assert p.done and p.body == b"hello world" and not p.keep_alive


def test_no_body_for_204_head_and_304():
    for method, status in (("DELETE", 204), ("HEAD", 200), ("GET", 304)):
        p = ResponseParser(method)
        p.feed(f"HTTP/1.1 {status} X\r\nContent-Length: 10\r\n\r\n".encode())
        assert p.done and p.body == b""


def test_skips_100_continue_and_103():
    raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\nHTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok"
    p = feed_all(ResponseParser("POST"), raw, 4)
    assert p.done and p.status == 201 and p.body == b"ok"


def test_upgrade_keeps_bytes_after_the_head():
    raw = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\x81\x02hi"
    p = ResponseParser("GET", upgrade=True)
    p.feed(raw)
    assert p.done and p.status == 101 and p.leftover == b"\x81\x02hi"
    p.feed(b"\x81\x01x")
    assert p.leftover == b"\x81\x02hi\x81\x01x"
    assert not p.keep_alive


def test_connection_close_and_http10():
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
    assert p.done and not p.keep_alive
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n")
    assert p.done and not p.keep_alive
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n")
    assert p.keep_alive


def test_extra_bytes_after_answer_spoil_keep_alive():
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nxGARBAGE")
    assert p.done and p.body == b"x" and not p.keep_alive


def test_errors():
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET").feed(b"HTTX/1.1 200 OK\r\n\r\n")
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET").feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n")
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET").feed(b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n")
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET").feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n")
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET", max_body=4).feed(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n")
    with pytest.raises(HTTPProtocolError):
        ResponseParser("GET", max_head=16).feed(b"HTTP/1.1 200 OK\r\nX-Long: " + b"a" * 64)
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc")
    with pytest.raises(IncompleteResponse) as info:
        p.feed_eof()
    assert info.value.received_any
    with pytest.raises(IncompleteResponse) as info:
        ResponseParser("GET").feed_eof()
    assert not info.value.received_any


def test_repeated_headers_and_tokens():
    p = ResponseParser("GET")
    p.feed(b"HTTP/1.1 200 OK\r\nSet-Thing: a\r\nset-thing: b\r\nConnection: keep-alive, Upgrade\r\nContent-Length: 0\r\n\r\n")
    assert p.headers.get("SET-THING") == "a, b"
    assert p.headers.get_all("set-thing") == ["a", "b"]
    assert p.headers.has_token("connection", "upgrade")
    assert p.headers.to_dict()["set-thing"] == "a, b"
    assert "Set-Thing" in p.headers


def test_build_request():
    data = build_request("POST", "/api/v1/x?a=1", "example.com", [("User-Agent", "t"), ("Content-Type", "application/json")], b'{"a":1}')
    head, body = data.split(b"\r\n\r\n", 1)
    lines = head.decode().split("\r\n")
    assert lines[0] == "POST /api/v1/x?a=1 HTTP/1.1"
    assert "Host: example.com" in lines and "Content-Length: 7" in lines
    assert body == b'{"a":1}'
    assert b"Content-Length" not in build_request("GET", "/", "h", [], None)
    assert b"Content-Length: 0" in build_request("POST", "/", "h", [], b"")
    with pytest.raises(ValueError):
        build_request("GET", "/a b", "h", [], None)
    with pytest.raises(ValueError):
        build_request("GET", "/", "h", [("X", "a\r\nInjected: 1")], None)


def test_encode_query():
    assert encode_query({"client": 3, "after": None, "q": "a b&c", "flag": True}) == "client=3&q=a%20b%26c&flag=true"
    assert encode_query({"clients": [1, 2]}) == "clients=1%2C2"
    assert encode_query(None) == ""


def test_parse_base_url():
    ep = parse_base_url("https://api.rove.wtf/api/v1/")
    assert (ep.scheme, ep.host, ep.port, ep.prefix, ep.tls) == ("https", "api.rove.wtf", 443, "/api/v1", True)
    assert ep.host_header == "api.rove.wtf" and ep.origin == "https://api.rove.wtf"
    ep = parse_base_url("http://127.0.0.1:8080/api/v1")
    assert ep.host_header == "127.0.0.1:8080" and not ep.tls
    ep = parse_base_url("http://[::1]:8080")
    assert ep.host_header == "[::1]:8080" and ep.prefix == ""
    assert parse_base_url("wss://x.example/api/v1").scheme == "https"
    for bad in ("", "ftp://x", "https://", "https://u:p@x/api/v1", "https://x/api/v1?a=1"):
        with pytest.raises(ValueError):
            parse_base_url(bad)
