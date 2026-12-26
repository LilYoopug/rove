"""HTTPS and WSS against the mock API behind TLS: certificate checks, host names and SNI.

The certificates are made for each run with the ``openssl`` command (skipped
without it): a throwaway CA, a server certificate for ``localhost`` and one
for another name.
"""

import asyncio
import os
import shutil
import ssl
import subprocess
import tempfile

import pytest
from mock_server import KEY, Running

from rove import AsyncRove, Rove, RoveConnectionError

pytestmark = pytest.mark.skipif(shutil.which("openssl") is None, reason="needs the openssl command to make test certificates")


def _openssl(*args, cwd):
    subprocess.run(["openssl", *args], cwd=cwd, check=True, capture_output=True)


@pytest.fixture(scope="module")
def certs():
    d = tempfile.mkdtemp(prefix="rove-sdk-tls-")
    try:
        _openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-days", "2",
                 "-subj", "/CN=rove-sdk test CA", "-addext", "basicConstraints=critical,CA:TRUE",
                 "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", "subjectKeyIdentifier=hash", cwd=d)
        for name, san in (("good", "DNS:localhost,IP:127.0.0.1"), ("wrong", "DNS:wrong.example")):
            with open(os.path.join(d, f"{name}.ext"), "w") as f:
                f.write(f"subjectAltName={san}\nbasicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
                        "extendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid,issuer\n")
            _openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", f"{name}.key", "-out", f"{name}.csr", "-subj", f"/CN={name}", cwd=d)
            _openssl("x509", "-req", "-in", f"{name}.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
                     "-out", f"{name}.pem", "-days", "2", "-extfile", f"{name}.ext", cwd=d)
        yield d
    finally:
        shutil.rmtree(d, ignore_errors=True)


class TLSMock:
    """The mock API with its listening socket behind TLS; ``sni`` collects the names clients asked for."""

    def __init__(self, certs, cert):
        self.sni = []
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(os.path.join(certs, f"{cert}.pem"), os.path.join(certs, f"{cert}.key"))
        ctx.sni_callback = lambda sock, name, c: self.sni.append(name)
        self.mock = Running()
        self.mock.httpd.socket = ctx.wrap_socket(self.mock.httpd.socket, server_side=True)
        self.url = f"https://localhost:{self.mock.port}/api/v1"

    def stop(self):
        self.mock.stop()


@pytest.fixture
def trusted(certs):
    ctx = ssl.create_default_context(cafile=os.path.join(certs, "ca.pem"))
    return ctx


def test_https_and_wss_with_a_trusted_certificate(certs, trusted):
    server = TLSMock(certs, "good")
    try:
        with Rove(KEY, base_url=server.url, ssl_context=trusted, timeout=5) as rove:
            assert rove.status().session.active
            assert rove.clients.launch(sandbox=True).client_ids == [1]
            with rove.events(kinds=["client"]) as stream:
                hello = stream.wait(lambda e: e.type == "hello", timeout=10)
                assert hello is not None and hello.kinds == ["client"]
                snapshot = stream.wait(lambda e: e.type == "clients", timeout=10)
                assert [c.id for c in snapshot.clients] == [1]
        assert server.sni and set(server.sni) == {"localhost"}  # SNI on every connection, HTTP and WebSocket
    finally:
        server.stop()


def test_async_https_and_wss(certs, trusted):
    server = TLSMock(certs, "good")

    async def main():
        async with AsyncRove(KEY, base_url=server.url, ssl_context=trusted, timeout=5) as rove:
            assert (await rove.status()).session.active
            async with rove.events(kinds=["job"]) as stream:
                hello = await stream.wait(lambda e: e.type == "hello", timeout=10)
                assert hello is not None and hello.kinds == ["job"]

    try:
        asyncio.run(main())
        assert server.sni and set(server.sni) == {"localhost"}
    finally:
        server.stop()


def test_an_unknown_certificate_authority_is_refused_and_not_retried(certs):
    server = TLSMock(certs, "good")
    try:
        rove = Rove(KEY, base_url=server.url, timeout=5)  # the system's trust store doesn't know the test CA
        pauses = []
        rove._transport._sleep = pauses.append
        with pytest.raises(RoveConnectionError) as info:
            rove.status()
        assert isinstance(info.value.cause, ssl.SSLCertVerificationError) and not info.value.may_have_reached_server
        assert pauses == []  # trying again won't fix a certificate
        with rove.events() as stream:  # reconnecting by default, but not over a certificate
            with pytest.raises(RoveConnectionError) as info:
                stream.next_event(timeout=10)
            assert isinstance(info.value.cause, ssl.SSLCertVerificationError) and stream.finished
        rove.close()
    finally:
        server.stop()


def test_a_certificate_for_another_name_is_refused(certs, trusted):
    server = TLSMock(certs, "wrong")
    try:
        rove = Rove(KEY, base_url=server.url, ssl_context=trusted, timeout=5, max_retries=0)
        with pytest.raises(RoveConnectionError) as info:
            rove.status()
        assert isinstance(info.value.cause, ssl.SSLCertVerificationError)
        assert "localhost" in str(info.value.cause) or "match" in str(info.value.cause).lower()

        async def main():
            async with AsyncRove(KEY, base_url=server.url, ssl_context=trusted, timeout=5, max_retries=0) as arove:
                with pytest.raises(RoveConnectionError):
                    await arove.status()

        asyncio.run(main())
        rove.close()
    finally:
        server.stop()
