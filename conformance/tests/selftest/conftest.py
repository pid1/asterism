"""Fixtures for peer-vs-peer self-tests on 127.0.0.1."""

from __future__ import annotations

import pytest

from asterism_conformance.peer import ScriptedPeer, ServerConfig
from asterism_conformance.trace import Trace
from selftest_helpers import DEMO_SECRET, DEMO_USER, FAST


@pytest.fixture
def trace(tmp_path):
    t = Trace(tmp_path / "trace.jsonl", tmp_path / "trace.pcap", name="selftest")
    yield t
    t.close()


@pytest.fixture
async def peers():
    lst: list[ScriptedPeer] = []
    yield lst
    for p in lst:
        await p.close()


@pytest.fixture
def make_server(trace, peers):
    async def _make(cfg: ServerConfig | None = None, **kw) -> ScriptedPeer:
        if cfg is None:
            cfg = ServerConfig(users={DEMO_USER: DEMO_SECRET})
        kw.setdefault("timing", FAST)
        kw.setdefault("name", "server")
        p = ScriptedPeer(trace=trace, server=cfg, **kw)
        await p.start()
        peers.append(p)
        return p

    return _make


@pytest.fixture
def make_client(trace, peers):
    async def _make(**kw) -> ScriptedPeer:
        kw.setdefault("timing", FAST)
        kw.setdefault("name", "client")
        p = ScriptedPeer(trace=trace, **kw)
        await p.start()
        peers.append(p)
        return p

    return _make

