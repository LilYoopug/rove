import asyncio
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(__file__))

from mock_server import KEY, READ_ONLY_KEY, Running  # noqa: E402

from rove import AsyncRove, Rove  # noqa: E402


class Sleeps(list):
    """Records retry pauses instead of sleeping them."""

    def __call__(self, seconds):
        self.append(seconds)


class AsyncSleeps(list):
    async def __call__(self, seconds):
        self.append(seconds)
        await asyncio.sleep(0)


@pytest.fixture
def mock():
    server = Running()
    try:
        yield server
    finally:
        server.stop()


@pytest.fixture
def rove(mock):
    client = Rove(KEY, base_url=mock.url, timeout=5, max_retries=3)
    client._transport._sleep = Sleeps()
    try:
        yield client
    finally:
        client.close()


@pytest.fixture
def ro_rove(mock):
    client = Rove(READ_ONLY_KEY, base_url=mock.url, timeout=5)
    try:
        yield client
    finally:
        client.close()


@pytest.fixture
def arove_factory(mock):
    made = []

    def make(**kw):
        kw.setdefault("timeout", 5)
        client = AsyncRove(kw.pop("key", KEY), base_url=mock.url, **kw)
        client._transport._sleep = AsyncSleeps()
        made.append(client)
        return client

    return make


def run(coro):
    return asyncio.run(coro)
