"""Audio announcement scenarios (ANN) against a managed asterism-host DUT
(node 1997) and scripted peers; no ASL3 VM needed. The DUT has no phrase
bank, so it announces with tones and CW. See conftest.py for the
environment variables; everything skips when ASTERISM_HOST_BIN is unset.

Who hears an announcement is asserted on the voice frames the DUT sends each
peer (its own pcap and what the peers received), never on log lines.
"""

from __future__ import annotations

import asyncio
import time

import pytest

from asterism_conformance.dut import DUT_NODE, LINK_CLIENT_NOCMD
from asterism_conformance.iax2 import FrameType, FullFrame, MiniFrame, ulaw_decode
from asterism_conformance.peer import CallOptions

from test_links import client_call, dut_packets, flushed, sent_by_dut

pytestmark = pytest.mark.asyncio

# A scripted peer that links in as this node (a [nodes] entry on 127.0.0.1;
# the source-IP check compares addresses, not ports).
PEER_NODE = "1996"


def audible(rx, threshold: int = 500) -> int:
    """Frames in a peer's received audio louder than ``threshold`` RMS."""
    n = 0
    for _, payload in rx:
        x = ulaw_decode(payload)
        if (sum(v * v for v in x) / max(1, len(x))) ** 0.5 > threshold:
            n += 1
    return n


def dut_voice(pkts, dut, to) -> int:
    """Voice frames (full or mini, not retransmissions) the DUT sent to ``to``."""
    return sum(1 for _, d, f in sent_by_dut(pkts, dut, to=to)
               if isinstance(f, MiniFrame)
               or (isinstance(f, FullFrame) and f.frametype == FrameType.VOICE and not f.retransmit))


async def settle(call, quiet_s: float = 1.5, timeout: float = 20.0) -> None:
    """Waits until ``call`` has received audio and then none for ``quiet_s``."""
    loop = asyncio.get_running_loop()
    deadline = loop.time() + timeout
    last, since = len(call.rx_audio), loop.time()
    while loop.time() < deadline:
        await asyncio.sleep(0.1)
        n = len(call.rx_audio)
        if n != last:
            last, since = n, loop.time()
        elif n and loop.time() - since >= quiet_s:
            return


async def link_in(peer, dut):
    opts = CallOptions(called_number=DUT_NODE, username="radio", secret=None, calling_number=PEER_NODE)
    call, res = await peer.call(dut.addr, opts, timeout=10)
    assert res.outcome == "accepted", f"scripted node link not accepted: {res}"
    assert await call.wait_answered(5)
    return call


@pytest.mark.scenario("ANN-01")
async def test_ANN_01_status_is_heard_by_the_requester(make_dut, make_peer, details):
    """A client sends *70: it receives the announcement as audio (tones and
    CW, no phrase bank), the status event is still emitted, and a second
    client on the node hears nothing (audience "local")."""
    dut = make_dut(announce=True)
    asker = await client_call(await make_peer(), dut)
    listener_peer = await make_peer()
    listener = await client_call(listener_peer, dut, user=LINK_CLIENT_NOCMD)
    await asyncio.sleep(1.5)
    t0 = time.time()
    n = len(dut.lines)
    await asker.send_dtmf("*70", mode="begin_end", duration=0.08, gap=0.08)
    status = await dut.wait_line(r"status for leg", 5, start=n)
    await settle(asker)
    await flushed(dut)
    pkts = dut_packets(dut, t0 - 0.1)
    details["status_line"] = status
    details["asker_frames"] = len(asker.rx_audio)
    details["asker_audible"] = audible(asker.rx_audio)
    details["listener_frames"] = len(listener.rx_audio)
    details["dut_voice_to_listener"] = dut_voice(pkts, dut, listener_peer.address)
    assert status is not None, "no Status event for *70"
    # "NIL" in CW with lead-in and tail is about 1.6 s: some 80 frames.
    assert len(asker.rx_audio) >= 50, f"requester heard {len(asker.rx_audio)} frames"
    assert audible(asker.rx_audio) >= 20, "the announcement is silent"
    assert len(listener.rx_audio) == 0 and details["dut_voice_to_listener"] == 0, \
        "another client heard a status meant for the requester"


async def _link_change(make_dut, make_peer, audience: str, port_offset: int):
    dut = make_dut(announce=True, announce_audience=audience, nodes={PEER_NODE: "127.0.0.1:4569"},
                   port=_port(port_offset))
    client = await client_call(await make_peer(), dut)
    await asyncio.sleep(1.5)
    node_peer = await make_peer()
    t0 = time.time()
    link = await link_in(node_peer, dut)
    await settle(client)
    await asyncio.sleep(1.0)
    await flushed(dut)
    pkts = dut_packets(dut, t0 - 0.1)
    return dut, client, link, node_peer, pkts


def _port(offset: int) -> int:
    import os

    return int(os.environ.get("ASTERISM_DUT_PORT", "4570")) + offset


@pytest.mark.scenario("ANN-02")
async def test_ANN_02_link_change_local_client_only(make_dut, make_peer, details):
    """A node links in: a client on the DUT hears the "connected"
    announcement, the linked node receives no announcement audio (audience
    "local") but still gets its TEXT; it hangs up and the client hears
    "disconnected". Positive control: with audience "all" the node hears it
    too."""
    dut, client, link, node_peer, pkts = await _link_change(make_dut, make_peer, "local", 0)
    to_node = dut_voice(pkts, dut, node_peer.address)
    details["local"] = {
        "client_frames": len(client.rx_audio),
        "client_audible": audible(client.rx_audio),
        "node_frames_received": len(link.rx_audio),
        "dut_voice_to_node": to_node,
        "node_texts": link.rx_text,
    }
    assert audible(client.rx_audio) >= 20, "the client did not hear the link come up"
    assert len(link.rx_audio) == 0 and to_node == 0, "a linked node received announcement audio"
    assert any(t.startswith("L ") for t in link.rx_text), f"no link list TEXT to the node: {link.rx_text}"
    before = len(client.rx_audio)
    assert await link.hangup()
    await asyncio.sleep(0.5)
    await settle(client)
    details["local"]["client_frames_after_hangup"] = len(client.rx_audio) - before
    assert audible(client.rx_audio[before:]) >= 20, "the client did not hear the link go down"
    dut.stop()

    dut, client, link, node_peer, pkts = await _link_change(make_dut, make_peer, "all", 1)
    to_node = dut_voice(pkts, dut, node_peer.address)
    details["all"] = {
        "client_audible": audible(client.rx_audio),
        "node_audible": audible(link.rx_audio),
        "dut_voice_to_node": to_node,
    }
    assert audible(client.rx_audio) >= 20
    assert audible(link.rx_audio) >= 20 and to_node > 0, "audience all: the node heard nothing"
