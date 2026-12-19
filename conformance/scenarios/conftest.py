"""Fixtures for scenarios against a device under test (DUT).

Environment:
  ASTERISM_DUT         host:port of the DUT (scenarios skip when unset)
  ASTERISM_DUT_USER    IAX2 client username (MD5)   } CLI-01 skips without these
  ASTERISM_DUT_SECRET  that user's secret           }
  ASTERISM_DUT_NODE    node number to dial (default 123456)
  ASTERISM_DUT_AUTH    set to "none" when the DUT is built without an auth plugin (AUTH-00)
  ASTERISM_BIND        local address to bind (default 0.0.0.0)

Link scenarios (test_links.py) manage their own DUT instead of ASTERISM_DUT:
  ASTERISM_HOST_BIN    asterism-host binary; managed-DUT scenarios skip when unset
  ASTERISM_DUT_PORT    its UDP port (default 4570: node 1997 in the ASL3 VM's table)
  ASTERISM_ASL3        host:port of the ASL3 reference peer (e.g. 127.0.0.1:4569);
                       scenarios that need it skip when unset or not running
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path

import pytest

from asterism_conformance.dut import LINK_CLIENT, LINK_CLIENT_NOCMD, Asl3, DutConfig, DutHost
from asterism_conformance.peer import ScriptedPeer, resolve_target


@dataclass(frozen=True)
class DutCreds:
    user: str | None
    secret: str | None
    node: str
    auth: str | None


@pytest.fixture
def dut():
    target = os.environ.get("ASTERISM_DUT")
    if not target:
        pytest.skip("ASTERISM_DUT is not set (host:port of the device under test)")
    return resolve_target(target)


@pytest.fixture
def creds() -> DutCreds:
    return DutCreds(
        user=os.environ.get("ASTERISM_DUT_USER") or None,
        secret=os.environ.get("ASTERISM_DUT_SECRET") or None,
        node=os.environ.get("ASTERISM_DUT_NODE") or "123456",
        auth=os.environ.get("ASTERISM_DUT_AUTH") or None,
    )


@pytest.fixture
async def client_peer(dut, scenario_trace):
    peer = ScriptedPeer(host=os.environ.get("ASTERISM_BIND", "0.0.0.0"), name="harness", trace=scenario_trace)
    await peer.start()
    yield peer
    await peer.close()


@pytest.fixture
def details(request):
    """Dict that ends up in the report row for this scenario."""
    d: dict = {}
    request.node.user_properties.append(("details", d))
    return d


@pytest.fixture
def host_bin() -> str:
    b = os.environ.get("ASTERISM_HOST_BIN")
    if not b:
        pytest.skip("ASTERISM_HOST_BIN is not set (path to asterism-host for managed-DUT scenarios)")
    if not Path(b).exists():
        pytest.skip(f"ASTERISM_HOST_BIN={b} does not exist")
    return b


@pytest.fixture
def make_dut(host_bin, scenario_trace, details):
    """Starts asterism-host as node 1997 with --control and --pcap."""
    duts: list[DutHost] = []

    def _make(**kw) -> DutHost:
        kw.setdefault("port", int(os.environ.get("ASTERISM_DUT_PORT", "4570")))
        kw.setdefault("clients", [(*LINK_CLIENT, True), (*LINK_CLIENT_NOCMD, False)])
        cfg = DutConfig(**kw)
        base = scenario_trace.jsonl_path
        d = DutHost(host_bin, cfg, base.parent / f"{base.stem}-dut", name=f"dut{len(duts)}")
        d.start()
        duts.append(d)
        details.setdefault("dut_pcaps", []).append(str(d.pcap_path))
        return d

    yield _make
    for d in duts:
        d.stop()


_ASL3_STATE: dict = {}


@pytest.fixture
async def asl3(details):
    """The ASL3 reference peer, with nodes 1998 and 1999 unlinked before and
    after, and idle (no links, transmitter and receiver unkeyed, so no queued
    link announcements) when the scenario starts."""
    target = os.environ.get("ASTERISM_ASL3")
    if not target:
        pytest.skip("ASTERISM_ASL3 is not set (host:port of the ASL3 reference peer)")
    if "ok" not in _ASL3_STATE:
        a = Asl3(resolve_target(target))
        _ASL3_STATE["ok"], _ASL3_STATE["why"] = a.available()
        _ASL3_STATE["asl3"] = a
    if not _ASL3_STATE["ok"]:
        pytest.skip(_ASL3_STATE["why"])
    a: Asl3 = _ASL3_STATE["asl3"]
    await a.restore_codecs()  # in case a COD scenario was interrupted
    await a.unlink_all()
    idle, waited, why = await a.wait_idle()
    details["asl3_idle_wait_s"] = waited
    if not idle:
        pytest.fail(f"ASL3 reference nodes not idle after {waited} s: {', '.join(why)}")
    yield a
    await a.unlink_all()


@pytest.fixture
async def make_peer(scenario_trace):
    peers: list[ScriptedPeer] = []

    async def _make(**kw) -> ScriptedPeer:
        kw.setdefault("host", "127.0.0.1")
        kw.setdefault("name", f"peer{len(peers)}")
        p = ScriptedPeer(trace=scenario_trace, **kw)
        await p.start()
        peers.append(p)
        return p

    yield _make
    for p in peers:
        await p.close()
