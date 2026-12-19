"""Node-link, bridge and reliability scenarios against a managed asterism-host
DUT (node 1997), the ASL3 reference peer (private nodes 1998 and 1999) and
scripted peers. See conftest.py for the environment variables.

Scenarios that need ASL3 skip when ASTERISM_ASL3 is unset or the VM is down;
all of them skip when ASTERISM_HOST_BIN is unset.
"""

from __future__ import annotations

import asyncio
import os
import random
import re
import time
from pathlib import Path

import pytest

from asterism_conformance.dut import DUT_NODE, LINK_CLIENT, LINK_CLIENT_NOCMD, read_pcap
from asterism_conformance.iax2 import (
    IE,
    AdpcmState,
    FrameType,
    FullFrame,
    GsmDecoder,
    IaxSubclass,
    InfoElements,
    MiniFrame,
    decode_frame,
    dominant_frequency,
    tone_fraction,
    ulaw_decode,
)
from asterism_conformance.peer import CallOptions, ScriptedPeer, ServerConfig

pytestmark = pytest.mark.asyncio

CAPTURES = Path(__file__).resolve().parents[1] / "captures" / "asl3"


def asl3_table() -> dict[str, str]:
    import os

    t = os.environ.get("ASTERISM_ASL3", "127.0.0.1:4569")
    return {"1998": t, "1999": t}


def _asl3_addr() -> tuple[str, int]:
    host, _, port = asl3_table()["1998"].rpartition(":")
    return host, int(port)


async def client_call(peer: ScriptedPeer, dut, user=LINK_CLIENT, name: str | None = None, **kw):
    if name is None:
        name = "CONFTEST" if user == LINK_CLIENT else "CONFLISTEN"
    opts = CallOptions(called_number=DUT_NODE, username=user[0], secret=user[1],
                       calling_number="0", calling_name=name, **kw)
    call, res = await peer.call(dut.addr, opts, timeout=10)
    assert res.outcome == "accepted", f"client not accepted: {res}"
    assert await call.wait_answered(5), "client not answered"
    return call


def leg_of(status: dict, node: str) -> dict | None:
    for leg in status.get("legs", []):
        if leg.get("id") == node:
            return leg
    return None


async def wait_leg(dut, node: str, timeout: float, *, outbound: bool | None = None) -> dict | None:
    def ok(s):
        leg = leg_of(s, node)
        return leg is not None and (outbound is None or leg["outbound"] == outbound)

    st = await dut.wait_status(ok, timeout)
    return leg_of(st, node) if ok(st) else None


async def wait_gone(dut, node: str, timeout: float) -> bool:
    st = await dut.wait_status(lambda s: leg_of(s, node) is None and not s["connecting"], timeout)
    return leg_of(st, node) is None


# -- DUT pcap analysis -------------------------------------------------------


def dut_packets(dut, since: float = 0.0):
    """(time, src, dst, frame) for every decodable packet in the DUT's pcap."""
    out = []
    for t, src, dst, payload in read_pcap(dut.pcap_path):
        if t < since:
            continue
        try:
            out.append((t, src, dst, decode_frame(payload)))
        except Exception:
            continue
    return out


def sent_by_dut(pkts, dut, *, to=None, call: int | None = None):
    return [(t, d, f) for t, s, d, f in pkts
            if s == dut.addr and (to is None or d == to) and (call is None or f.src_call == call)]


def voice_count(frames) -> int:
    n = 0
    for _, _, f in frames:
        if isinstance(f, MiniFrame):
            n += 1
        elif isinstance(f, FullFrame) and f.frametype == FrameType.VOICE and not f.retransmit:
            n += 1
    return n


def texts(frames) -> list[str]:
    return [f.payload.rstrip(b"\x00").decode("utf-8", "replace") for _, _, f in frames
            if isinstance(f, FullFrame) and f.frametype == FrameType.TEXT and not f.retransmit]


async def flushed(dut) -> None:
    await asyncio.sleep(0.7)  # the DUT flushes its pcap every 500 ms


# -- capture reference strings ------------------------------------------------


def capture_texts(summary: str, src_call: int) -> list[str]:
    """TEXT strings sent by ``src_call`` in a capture summary's full-frame table."""
    out = []
    for line in (CAPTURES / summary).read_text().splitlines():
        m = re.match(r"\s*\d+\s+\S+\s+\S+\s+\S+\s+(\d+)\s+\d+\s.*TEXT=\"(.*)\"$", line)
        if m and int(m.group(1)) == src_call:
            out.append(m.group(2))
    return out


# ---------------------------------------------------------------------------
# LNK
# ---------------------------------------------------------------------------


@pytest.mark.scenario("LNK-01")
async def test_LNK_01_dut_connects_to_asl3(make_dut, asl3, details):
    """DUT links to ASL3 1998 transceive: Up within 3 s; `rpt nodes 1998` lists T1997."""
    dut = make_dut(nodes=asl3_table())
    t0 = time.monotonic()
    dut.cmd("connect 1998 transceive")
    leg = await wait_leg(dut, "1998", 3.0, outbound=True)
    details["up_after_s"] = round(time.monotonic() - t0, 3)
    assert leg is not None, f"link not up within 3 s: {await dut.status()}"
    nodes = await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    details["asl3_rpt_nodes_1998"] = nodes
    assert "T1997" in nodes
    details["lstats"] = (await asl3.rx("rpt lstats 1998")).strip().splitlines()[-1:]


@pytest.mark.scenario("LNK-02")
async def test_LNK_02_asl3_connects_to_dut(make_dut, asl3, details):
    """ASL3 1998 links to the DUT: accepted by asl-node with the source-IP check on."""
    dut = make_dut(nodes=asl3_table(), enforce_source_ip=True)
    await asl3.fun("1998", "*31997")
    leg = await wait_leg(dut, "1998", 8.0, outbound=False)
    assert leg is not None, f"inbound link from 1998 not up: {await dut.status()}"
    details["seen_from"] = leg["peer"]
    details["table_says"] = asl3_table()["1998"]
    assert leg["peer"].rsplit(":", 1)[0] == asl3_table()["1998"].rsplit(":", 1)[0]
    nodes = await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    details["asl3_rpt_nodes_1998"] = nodes
    assert "T1997" in nodes
    assert "auth rejected" not in dut.log_path.read_text()


@pytest.mark.scenario("TOK-03")
async def test_TOK_03_duplicate_calltoken_after_stall(make_dut, make_peer, details):
    """Issue #58. The DUT's CALLTOKEN reaches the client only after the
    client's retransmission timer, so the client re-sends its empty NEW and
    both CALLTOKENs arrive back to back (what a stalled receive path looks
    like from the client). The call must still complete: the DUT answers
    every empty NEW statelessly, and the client must not take the stateless
    reply's source call number as the call's."""
    dut = make_dut()
    loop = asyncio.get_running_loop()
    arrive_at: list[float] = []

    def stalled(direction, _data, fr):
        if direction == "rx" and isinstance(fr, FullFrame) and fr.is_iax(IaxSubclass.CALLTOKEN):
            if not arrive_at:
                arrive_at.append(loop.time() + 0.7)  # the client's initial RTO is 0.5 s
            return max(0.0, arrive_at[0] - loop.time())
        return 0.0

    peer = await make_peer(delay_hook=stalled)
    opts = CallOptions(called_number=DUT_NODE, username=LINK_CLIENT[0], secret=LINK_CLIENT[1],
                       calling_number="0", calling_name="TOK03")
    call, res = await peer.call(dut.addr, opts, timeout=10)
    await asyncio.sleep(0.5)
    rx_tokens = [r for r in peer.trace.frames("rx") if r.get("name") == "CALLTOKEN"]
    tx_news = [r for r in peer.trace.frames("tx") if r.get("name") == "NEW"]
    details.update(outcome=res.outcome, detail=res.detail, calltokens=len(rx_tokens), news=len(tx_news),
                   remote_call=call.remote_callno, stateless_src=[r.get("src") for r in rx_tokens])
    assert len(rx_tokens) == 2, "the DUT should answer both empty NEWs"
    assert res.outcome == "accepted", f"call failed after a duplicate CALLTOKEN: {res}"
    assert call.remote_callno not in (0, rx_tokens[0].get("src"))
    assert await call.wait_answered(5)
    assert await call.hangup()


# -- TOK-01 -------------------------------------------------------------------


def token_exchange(dut, peer_addr: tuple[str, int]) -> dict:
    """The DUT's outbound call-token exchange with ``peer_addr``, from the
    DUT's own pcap: its NEWs (first transmissions), the CALLTOKENs it
    received, and the frames it sent afterwards."""
    pkts = dut_packets(dut)
    news, tokens, later = [], [], []
    for t, src, dst, f in pkts:
        if not isinstance(f, FullFrame):
            continue
        if src == dut.addr and dst == peer_addr:
            if f.is_iax(IaxSubclass.NEW):
                if not f.retransmit:
                    news.append((t, f))
            elif tokens:
                later.append((t, f))
        elif src == peer_addr and dst == dut.addr and f.is_iax(IaxSubclass.CALLTOKEN):
            tokens.append((t, f))
    return {"news": news, "tokens": tokens, "later": later}


def check_token_exchange(x: dict, details: dict) -> tuple[FullFrame, FullFrame, bytes]:
    """TOK-01's checks. Returns (first NEW, re-sent NEW, token)."""
    news, tokens = x["news"], x["tokens"]
    assert news, "the DUT sent no NEW"
    assert tokens, "no CALLTOKEN reached the DUT"
    first = news[0][1]
    first_ies = first.ies
    details["first_new"] = {"src_call": first.src_call, "dst_call": first.dst_call, "oseqno": first.oseqno,
                            "calltoken_ie": (first_ies.get(IE.CALLTOKEN) or b"").hex() if IE.CALLTOKEN in first_ies else None}
    assert first.dst_call == 0
    assert first_ies.get(IE.CALLTOKEN) == b"", "the first NEW must carry an empty CALLTOKEN IE"
    t_tok, tok_frame = tokens[0]
    token = tok_frame.ies.get(IE.CALLTOKEN)
    details["calltoken"] = {"src_call": tok_frame.src_call, "dst_call": tok_frame.dst_call, "length": len(token or b"")}
    assert token, "CALLTOKEN without a token"
    resent = [f for t, f in news if t >= t_tok]
    assert resent, "the DUT did not re-send NEW after CALLTOKEN"
    second = resent[0]
    second_ies = second.ies
    details["resent_new"] = {"src_call": second.src_call, "dst_call": second.dst_call, "oseqno": second.oseqno,
                             "iseqno": second.iseqno, "timestamp": second.timestamp,
                             "token_matches": second_ies.get(IE.CALLTOKEN) == token}
    assert second_ies.get(IE.CALLTOKEN) == token, "re-sent NEW does not carry the CALLTOKEN's token exactly"
    assert second.src_call == first.src_call, "re-sent NEW changed the source call number"
    assert second.dst_call == 0 and second.oseqno == 0
    rest = lambda ies: [(i, v) for i, v in ies.items if i != IE.CALLTOKEN]  # noqa: E731
    assert rest(second_ies) == rest(first_ies), "re-sent NEW differs from the first beyond the token"
    return first, second, token


@pytest.mark.scenario("TOK-01")
@pytest.mark.parametrize("duplicate", ["none", "before_accept", "after_up"])
@pytest.mark.parametrize("stateless_src", [0, 1])
async def test_TOK_01_outbound_calltoken_scripted(stateless_src, duplicate, make_dut, make_peer, details):
    """The DUT links to a scripted node (1996) that requires call tokens and
    answers from source call ``stateless_src`` (0 per the call-token
    document, 1 like ASL3). The first NEW carries an empty CALLTOKEN IE; the
    re-sent NEW carries exactly the token received, from the same source call
    number, otherwise unchanged; the link comes up and the DUT addresses the
    server's real call number, never the stateless one.

    ``duplicate``: a second (late) CALLTOKEN reaches the DUT right after it
    re-sent NEW, before the server's ACCEPT ("before_accept", what a
    retransmitted empty NEW produces; compare TOK-03), or once the link is up
    ("after_up"). Either way the link must come up and stay up with one call
    on the server."""
    peer: ScriptedPeer | None = None
    injected: list[str] = []
    dut_box: list = []

    def inject(dst_call: int, why: str) -> None:
        assert peer is not None and peer.server_logic is not None
        tok = peer.server_logic.make_token(dut_box[0].addr)
        f = FullFrame(stateless_src, dst_call, 0, 0, 1, FrameType.IAX, IaxSubclass.CALLTOKEN,
                      InfoElements().add(IE.CALLTOKEN, tok).encode())
        peer.send_raw(f.encode(), dut_box[0].addr)
        injected.append(why)

    def hook(direction, _data, fr) -> bool:
        if (duplicate == "before_accept" and not injected and direction == "rx" and isinstance(fr, FullFrame)
                and fr.is_iax(IaxSubclass.NEW) and fr.ies.get(IE.CALLTOKEN)):
            # Before the server sees the tokened NEW, so before its ACCEPT.
            inject(fr.src_call, "before_accept")
        return False

    peer = await make_peer(server=ServerConfig(auth="open", stateless_src_call=stateless_src, media="none"),
                           drop_hook=hook, seed=7)
    dut = make_dut(nodes={"1996": f"127.0.0.1:{peer.address[1]}"})
    dut_box.append(dut)
    dut.cmd("connect 1996")
    leg = await wait_leg(dut, "1996", 3.0, outbound=True)
    assert leg is not None, f"link to the scripted node not up within 3 s: {await dut.status()}"
    if duplicate == "after_up":
        await flushed(dut)
        inject(token_exchange(dut, peer.address)["news"][0][1].src_call, "after_up")
    await asyncio.sleep(1.5)
    await flushed(dut)
    st = await dut.status()
    x = token_exchange(dut, peer.address)
    first, second, _ = check_token_exchange(x, details)
    calls = peer.server_logic.calls
    tokened = [f for _, f in x["news"] if f.ies.get(IE.CALLTOKEN)]
    details.update(duplicate=duplicate, injected=injected, server_calls=len(calls),
                   news_with_token=len(tokened), calltokens_received=len(x["tokens"]),
                   dut_frames_after=sorted({f.name for _, f in x["later"]}))
    assert injected == ([] if duplicate == "none" else [duplicate])
    assert len(calls) == 1, f"the server allocated {len(calls)} calls"
    server_call = calls[0].local_callno
    assert calls[0].remote_callno == first.src_call
    to_server = [f for _, f in x["later"] if f.dst_call == server_call]
    stray = [(f.name, f.dst_call) for _, f in x["later"] if f.dst_call != server_call]
    details.update(frames_to_server_call=len(to_server), dut_stray_frames=stray)
    assert to_server, "the DUT never addressed the server's call number"
    assert not [f for _, f in x["later"] if f.is_iax(IaxSubclass.HANGUP, IaxSubclass.REJECT)], "DUT hung up"
    if duplicate == "after_up":
        # Observed: the late CALLTOKEN matches no call (its source call
        # number is the stateless one), so the DUT answers it with one
        # stateless INVAL to that number, and otherwise ignores it.
        assert len(tokened) == 1, "a CALLTOKEN on an established link made the DUT re-send NEW"
        assert all(s == ("INVAL", stateless_src) for s in stray), f"unexpected frames: {stray}"
        assert len(stray) <= 1
    else:
        assert stray == [], f"DUT sent frames to call numbers other than the server's: {stray}"
    if duplicate == "none":
        assert len(tokened) == 1 and len(x["tokens"]) == 1
    if duplicate == "before_accept":
        # Observed: the DUT is still waiting for ACCEPT, takes the second
        # token and re-sends NEW once more (same source call number); the
        # server treats it as a retransmission of the call it already has.
        assert len(tokened) <= 2 and len({f.src_call for f in tokened}) == 1
    leg = leg_of(st, "1996")
    assert leg is not None and leg["outbound"], f"link dropped: {st}"


@pytest.mark.scenario("TOK-01")
async def test_TOK_01_outbound_calltoken_asl3(make_dut, asl3, details):
    """The same exchange with the ASL3 reference peer (which answers with a
    CALLTOKEN from source call 1): the DUT links to 1998."""
    dut = make_dut(nodes=asl3_table())
    dut.cmd("connect 1998 transceive")
    leg = await wait_leg(dut, "1998", 5.0, outbound=True)
    assert leg is not None, f"link not up within 5 s: {await dut.status()}"
    await flushed(dut)
    x = token_exchange(dut, _asl3_addr())
    first, _, _ = check_token_exchange(x, details)
    to_call = {f.dst_call for _, f in x["later"]}
    details["dut_dst_calls"] = sorted(to_call)
    assert len(to_call) == 1 and 0 not in to_call, f"DUT addressed {to_call}"
    assert to_call != {x["tokens"][0][1].src_call}, "DUT took the CALLTOKEN's source call number"
    nodes = await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    details["asl3_rpt_nodes_1998"] = nodes
    assert "T1997" in nodes


@pytest.mark.scenario("LNK-03")
async def test_LNK_03_source_ip_mismatch_rejected(make_dut, make_peer, details):
    """A `radio` NEW claiming a node whose lookup address differs from its
    source is REJECTed; a matching claim is accepted (positive control)."""
    dut = make_dut(nodes={"1998": "192.0.2.10:4569", "1996": "127.0.0.1:4569"})
    peer = await make_peer()

    def opts(calling):
        return CallOptions(called_number=DUT_NODE, username="radio", secret=None, calling_number=calling)

    call, res = await peer.call(dut.addr, opts("1998"), timeout=10)
    details["mismatch"] = {"outcome": res.outcome, "cause": res.cause, "code": res.causecode,
                           "authreq": res.authreq}
    assert res.token, "no call-token exchange"
    assert res.outcome == "rejected", f"mismatched source accepted or not refused: {res}"
    assert not res.authreq
    call, res = await peer.call(dut.addr, opts("1995"), timeout=10)
    details["unknown_node"] = res.outcome
    assert res.outcome == "rejected"
    call, res = await peer.call(dut.addr, opts("1996"), timeout=10)
    details["match"] = res.outcome
    assert res.outcome == "accepted", f"positive control failed: {res}"
    assert await call.wait_answered(5)
    assert await call.hangup()


def own_lan_ipv4() -> str | None:
    """This machine's private (RFC 1918) IPv4 address, if it has one: the
    source address of a UDP socket connected towards a documentation address
    (connecting a UDP socket sends nothing)."""
    import ipaddress
    import socket

    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("192.0.2.1", 9))
        ip = s.getsockname()[0]
    except OSError:
        return None
    finally:
        s.close()
    return ip if ipaddress.IPv4Address(ip).is_private and not ipaddress.IPv4Address(ip).is_loopback else None


@pytest.mark.scenario("LNK-06")
async def test_LNK_06_same_nat_source(make_dut, make_peer, details):
    """Same NAT: a `radio` NEW from a LAN address claiming a node whose lookup
    address is the DUT's own public address (`public_ip`) is accepted with
    `allow_same_nat` (the default); the same claim from loopback, a LAN claim
    for a node registered elsewhere, and any LAN claim with `allow_same_nat`
    off or no `public_ip` are REJECTed."""
    lan = own_lan_ipv4()
    if lan is None:
        pytest.skip("this machine has no private IPv4 address to call from")
    port = int(os.environ.get("ASTERISM_DUT_PORT", "4570"))
    # 203.0.113.5 plays the DUT's public address, 198.51.100.7 somewhere else.
    table = {"1998": "203.0.113.5:4569", "1996": "198.51.100.7:4569"}
    lan_peer = await make_peer(host=lan, name="lan")
    lo_peer = await make_peer(host="127.0.0.1", name="loopback")

    async def claim(peer, target, calling):
        opts = CallOptions(called_number=DUT_NODE, username="radio", secret=None, calling_number=calling)
        call, res = await peer.call(target, opts, timeout=10)
        if res.outcome == "accepted":
            assert await call.wait_answered(5)
            assert await call.hangup()
        return res

    dut = make_dut(bind="0.0.0.0", port=port, nodes=table, public_ip="203.0.113.5")
    res = await claim(lan_peer, (lan, port), "1998")
    details["lan_claims_own_public"] = res.outcome
    assert res.token, "no call-token exchange"
    assert res.outcome == "accepted", f"same-NAT link refused: {res}"
    res = await claim(lan_peer, (lan, port), "1996")
    details["lan_claims_elsewhere"] = res.outcome
    assert res.outcome == "rejected"
    res = await claim(lo_peer, ("127.0.0.1", port), "1998")
    details["loopback_claims_own_public"] = res.outcome
    assert res.outcome == "rejected", "loopback is not the LAN"
    dut.stop()

    off = make_dut(bind="0.0.0.0", port=port, nodes=table, public_ip="203.0.113.5", allow_same_nat=False)
    res = await claim(lan_peer, (lan, port), "1998")
    details["allow_same_nat_off"] = res.outcome
    assert res.outcome == "rejected"
    off.stop()

    unknown = make_dut(bind="0.0.0.0", port=port, nodes=table)
    res = await claim(lan_peer, (lan, port), "1998")
    details["public_ip_unknown"] = res.outcome
    assert res.outcome == "rejected"


@pytest.mark.scenario("LNK-04")
async def test_LNK_04_monitor_sends_no_audio(make_dut, make_peer, asl3, details):
    """DUT monitors 1998 (*2): a client talking on the DUT never reaches ASL3,
    while ASL3's audio reaches the client."""
    dut = make_dut(nodes=asl3_table())
    dut.cmd("connect 1998 monitor")
    leg = await wait_leg(dut, "1998", 5.0, outbound=True)
    assert leg is not None
    details["leg"] = {k: leg[k] for k in ("leg", "role", "send", "receive")}
    assert (leg["send"], leg["receive"], leg["role"]) == (False, True, "R")
    peer = await make_peer()
    call = await client_call(peer, dut)
    t0 = time.time()
    sent = await call.send_tone(1000, 3.0)
    await asyncio.sleep(1.0)
    await asl3.playback("1998")
    await asyncio.sleep(5.0)
    await flushed(dut)
    pkts = dut_packets(dut, t0 - 0.5)
    to_asl3 = sent_by_dut(pkts, dut, to=_asl3_addr(), call=leg["leg"])
    details["client_frames_sent"] = sent
    details["dut_voice_to_asl3"] = voice_count(to_asl3)
    details["client_heard_frames"] = len(call.rx_audio)
    details["client_link_lists"] = [t for t in call.rx_text if t.startswith("L")]
    details["asl3_rpt_nodes_1998"] = await asl3.rpt_nodes("1998")
    assert voice_count(to_asl3) == 0, "DUT sent audio on a monitor link"
    assert len(call.rx_audio) > 50, "ASL3 audio did not reach the client through the monitor link"
    assert "L R1998" in call.rx_text


@pytest.mark.scenario("LNK-05")
async def test_LNK_05_disconnect_either_side(make_dut, make_peer, asl3, details):
    """Disconnect from the DUT, then from ASL3: !!DISCONNECT!!, HANGUP about
    400 ms later, ACKed; both sides' link lists update."""
    dut = make_dut(nodes=asl3_table())
    peer = await make_peer()
    call = await client_call(peer, dut)
    # a) DUT disconnects.
    dut.cmd("connect 1998")
    leg = await wait_leg(dut, "1998", 5.0)
    assert leg is not None
    await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    await asyncio.sleep(0.5)
    t0 = time.time()
    dut.cmd("disconnect 1998")
    gone = await wait_gone(dut, "1998", 5.0)
    nodes = await asl3.wait_nodes("1998", lambda v: not v, 6)
    await flushed(dut)
    pkts = dut_packets(dut, t0 - 0.1)
    mine = sent_by_dut(pkts, dut, to=_asl3_addr(), call=leg["leg"])
    disc = [t for t, _, f in mine if isinstance(f, FullFrame) and f.frametype == FrameType.TEXT
            and f.payload.startswith(b"!!DISCONNECT!!") and not f.retransmit]
    hang = [t for t, _, f in mine if isinstance(f, FullFrame) and f.is_iax(IaxSubclass.HANGUP)
            and not f.retransmit]
    acks = [f for t, s, d, f in pkts if s == _asl3_addr() and d == dut.addr and isinstance(f, FullFrame)
            and f.dst_call == leg["leg"] and f.is_iax(IaxSubclass.ACK)]
    details["dut_side"] = {"gone": gone, "asl3_nodes": nodes, "disconnect_texts": len(disc),
                           "hangup_delay_ms": round((hang[0] - disc[0]) * 1000) if disc and hang else None,
                           "acks_from_asl3": len(acks)}
    assert gone and not nodes
    assert disc and hang, "no !!DISCONNECT!! or HANGUP"
    assert 0.3 <= hang[0] - disc[0] <= 1.0
    assert acks, "HANGUP not ACKed"
    # b) ASL3 disconnects.
    dut.cmd("connect 1998")
    leg = await wait_leg(dut, "1998", 5.0)
    assert leg is not None
    await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    n_lines = len(dut.lines)
    await asl3.fun("1998", "*11997")
    gone = await wait_gone(dut, "1998", 6.0)
    nodes = await asl3.wait_nodes("1998", lambda v: not v, 6)
    got_disc = await dut.wait_line(r'text .* "!!DISCONNECT!!"', 1.0, start=n_lines)
    down = await dut.wait_line(r"leg down .*peer hung up", 1.0, start=n_lines)
    details["asl3_side"] = {"gone": gone, "asl3_nodes": nodes, "got_disconnect": bool(got_disc),
                            "down": down}
    assert gone and not nodes and got_disc and down
    # The client saw the DUT's link list follow both changes.
    lists = [t for t in call.rx_text if t.startswith("L")]
    details["client_link_lists"] = lists
    assert lists.count("L T1998") >= 2 and lists[-1] == "L "


@pytest.mark.scenario("TXT-01")
async def test_TXT_01_link_text_matches_capture(make_dut, asl3, details):
    """Link-list and telemetry strings the DUT sends match the ASL3 capture
    (the commanding side of asl3-link-1998-1999: call 1261), with node
    numbers substituted; ASL3's strings to the DUT are understood."""
    ref = capture_texts("asl3-link-1998-1999.summary.txt", 1261)
    sub = {"1998": DUT_NODE, "1999": "1998"}
    ref = [re.sub(r"199[89]", lambda m: sub[m.group(0)], t) for t in ref]
    details["capture_commanding_side"] = ref
    # Announcements on (as asterism-host defaults): the TEXT ASL3 expects is
    # sent all the same.
    dut = make_dut(nodes=asl3_table(), announce=True)
    t0 = time.time()
    dut.cmd("connect 1998")
    leg = await wait_leg(dut, "1998", 5.0)
    assert leg is not None
    await asyncio.sleep(1.0)
    await asl3.fun("1998", "*31999")  # ASL3 sends telemetry and a new link list to us
    st = await dut.wait_status(lambda s: (leg_of(s, "1998") or {}).get("remote_links") == ["T1999"], 8)
    details["remote_links"] = (leg_of(st, "1998") or {}).get("remote_links")
    dut.cmd("disconnect 1998")
    await wait_gone(dut, "1998", 5)
    await flushed(dut)
    pkts = dut_packets(dut, t0 - 0.1)
    ours = texts(sent_by_dut(pkts, dut, to=_asl3_addr(), call=leg["leg"]))
    theirs = texts([(t, d, f) for t, s, d, f in pkts if s == _asl3_addr() and d == dut.addr
                    and getattr(f, "dst_call", None) == leg["leg"]])
    details["dut_sent"] = ours
    details["asl3_sent"] = theirs
    # Setup: !NEWKEY1!, T COMPLETE, L, T CONNECTED (capture frames 11, 13-15).
    assert ours[:4] == ref[:4], f"{ours[:4]} != {ref[:4]}"
    # Teardown: !!DISCONNECT!!, T COMPLETE (capture frames 469-470).
    assert ours[-2:] == ref[-2:], f"{ours[-2:]} != {ref[-2:]}"
    assert all(re.fullmatch(r"L( ([TR][^,]+(,[TR][^,]+)*)?)?", t) for t in ours if t.startswith("L"))
    for want in ("!NEWKEY1!", "T 1998 COMPLETE", "T 1998 CONNECTED,1998,1999", "L T1999"):
        assert want in theirs, f"{want!r} not received from ASL3: {theirs}"
    assert details["remote_links"] == ["T1999"]


# ---------------------------------------------------------------------------
# CLI-02, BR
# ---------------------------------------------------------------------------


@pytest.mark.scenario("CLI-02")
async def test_CLI_02_dtmf_connects(make_dut, make_peer, asl3, details):
    """A client sends *31998 as DTMF; the DUT links to ASL3. A client without
    may_command cannot; DTMF is never forwarded."""
    dut = make_dut(nodes=asl3_table())
    peer = await make_peer()
    listener = await client_call(peer, dut, user=LINK_CLIENT_NOCMD)
    await listener.send_dtmf("*31999", mode="rfc", duration=0.05, gap=0.05)
    call = await client_call(peer, dut)
    t0 = time.time()
    await call.send_dtmf("*31998", mode="begin_end", duration=0.08, gap=0.08)
    leg = await wait_leg(dut, "1998", 6.0, outbound=True)
    details["linked_after_s"] = round(time.time() - t0, 2)
    assert leg is not None, f"*31998 did not link: {dut.lines[-10:]}"
    nodes = await asl3.wait_nodes("1998", lambda v: "T1997" in v, 5)
    details["asl3_rpt_nodes_1998"] = nodes
    assert "T1997" in nodes
    st = await dut.status()
    details["listener_command_linked_1999"] = leg_of(st, "1999") is not None
    assert leg_of(st, "1999") is None and not st["connecting"]
    await flushed(dut)
    dtmf_out = [f for t, s, d, f in dut_packets(dut, t0 - 5) if s == dut.addr and isinstance(f, FullFrame)
                and f.frametype in (FrameType.DTMF, FrameType.DTMF_BEGIN)]
    assert not dtmf_out, "DUT forwarded DTMF"


def loud_count(frames, threshold: int = 500) -> int:
    """Voice frames whose RMS is above ``threshold`` (ASL3 streams digital
    silence to its links while its own transmitter is keyed for local
    telemetry, so frame counts alone do not show who is talking)."""
    n = 0
    for _, _, f in frames:
        if isinstance(f, MiniFrame) or (isinstance(f, FullFrame) and f.frametype == FrameType.VOICE
                                        and not f.retransmit):
            x = ulaw_decode(f.payload)
            if (sum(v * v for v in x) / max(1, len(x))) ** 0.5 > threshold:
                n += 1
    return n


async def wait_quiet(dut, legs: list[int], quiet_s: float = 3.0, timeout: float = 60.0) -> bool:
    """Waits until none of ``legs`` has been keyed for ``quiet_s``. ASL3 speaks
    a link announcement after every connect and disconnect (about 10 to 14 s
    each, queued and played one after another) and streams silence to its
    links meanwhile. The ``asl3`` fixture starts the scenario with both nodes
    idle, so only the announcements for this scenario's own two links are
    left to wait for."""
    loop = asyncio.get_running_loop()
    deadline = loop.time() + timeout
    since = loop.time()
    while loop.time() < deadline:
        st = await dut.status()
        if any(leg["rx_keyed"] for leg in st["legs"] if leg["leg"] in legs):
            since = loop.time()
        elif loop.time() - since >= quiet_s:
            return True
        await asyncio.sleep(0.2)
    return False


async def wait_burst(dut, leg: int, timeout: float = 30.0) -> None:
    """Waits for ``leg`` to key and then unkey."""
    def keyed(s):
        return any(x["leg"] == leg and x["rx_keyed"] for x in s["legs"])

    await dut.wait_status(keyed, timeout)
    await dut.wait_status(lambda s: not keyed(s), timeout)


@pytest.mark.scenario("BR-01")
async def test_BR_01_three_legs(make_dut, make_peer, asl3, details):
    """Client + ASL3 1998 + ASL3 1999 on the DUT: each hears the other two and
    not itself (ASL3 talks with `rpt playback`, the client with a tone).
    Counted in audible frames the DUT sends each leg."""
    dut = make_dut(nodes=asl3_table())
    peer = await make_peer()
    call = await client_call(peer, dut)
    dut.cmd("connect 1998")
    dut.cmd("connect 1999")
    a = await wait_leg(dut, "1998", 6.0)
    b = await wait_leg(dut, "1999", 6.0)
    assert a and b, await dut.status()
    await asl3.wait_nodes("1999", lambda v: "T1997" in v, 5)
    legs = [a["leg"], b["leg"]]
    asl3_addr = _asl3_addr()
    windows = {}
    for name, node in (("1998 talks", "1998"), ("client talks", None), ("1999 talks", "1999")):
        tq = time.monotonic()
        quiet = await wait_quiet(dut, legs)
        details.setdefault("quiet_before", {})[name] = quiet
        details.setdefault("quiet_wait_s", {})[name] = round(time.monotonic() - tq, 1)
        assert quiet, "ASL3 kept transmitting for 60 s (see docs/conformance.md: queued link announcements)"
        t = time.time()
        if node is None:
            await call.send_tone(1000, 2.0)
            await asyncio.sleep(0.5)
        else:
            await asl3.playback(node)
            await wait_burst(dut, a["leg"] if node == "1998" else b["leg"])
            await asyncio.sleep(0.5)
        windows[name] = (t, time.time())
    await flushed(dut)
    pkts = dut_packets(dut)
    counts = {}
    for name, (t0, t1) in windows.items():
        w = [p for p in pkts if t0 <= p[0] <= t1]
        counts[name] = {
            "to_1998": loud_count(sent_by_dut(w, dut, to=asl3_addr, call=a["leg"])),
            "to_1999": loud_count(sent_by_dut(w, dut, to=asl3_addr, call=b["leg"])),
            "to_client": loud_count(sent_by_dut(w, dut, to=peer.address)),
        }
    details["audible_frames_from_dut"] = counts
    c = counts
    assert c["1998 talks"]["to_1999"] > 20 and c["1998 talks"]["to_client"] > 20
    assert c["1998 talks"]["to_1998"] == 0, "1998 heard itself"
    assert c["client talks"]["to_1998"] > 50 and c["client talks"]["to_1999"] > 50
    assert c["client talks"]["to_client"] == 0, "client heard itself"
    assert c["1999 talks"]["to_1998"] > 20 and c["1999 talks"]["to_client"] > 20
    assert c["1999 talks"]["to_1999"] == 0, "1999 heard itself"


@pytest.mark.scenario("BR-02")
async def test_BR_02_ninth_leg_rejected(make_dut, make_peer, details):
    """With max_legs 8, eight clients are accepted and the ninth is REJECTed
    cleanly (after authentication, cause code 34)."""
    dut = make_dut(max_legs=8)
    peer = await make_peer()
    calls, outcomes = [], []
    for i in range(9):
        if i >= 5:
            await asyncio.sleep(2.1)  # stay under the per-IP NEW rate limit (5 per 10 s)
        opts = CallOptions(called_number=DUT_NODE, username=LINK_CLIENT[0], secret=LINK_CLIENT[1],
                           calling_number="0", calling_name=f"CONF{i}")
        call, res = await peer.call(dut.addr, opts, timeout=10)
        outcomes.append({"outcome": res.outcome, "cause": res.cause, "code": res.causecode})
        calls.append(call)
    details["outcomes"] = outcomes
    assert [o["outcome"] for o in outcomes[:8]] == ["accepted"] * 8, outcomes
    assert outcomes[8]["outcome"] == "rejected", outcomes[8]
    assert outcomes[8]["code"] == 34
    st = await dut.status()
    details["dut_legs"] = len(st["legs"])
    assert len(st["legs"]) == 8
    for c in calls[:8]:
        await c.hangup()


# ---------------------------------------------------------------------------
# REL
# ---------------------------------------------------------------------------


@pytest.mark.scenario("REL-01")
async def test_REL_01_loss_and_jitter(make_dut, make_peer, details):
    """5 % random loss and up to 50 ms jitter on full frames, both directions:
    retransmissions recover every exchange and the call never desyncs."""
    dut = make_dut()
    rng = random.Random(5456)

    def is_full(fr) -> bool:
        return isinstance(fr, FullFrame)

    def drop(direction, data, fr):
        return is_full(fr) and rng.random() < 0.05

    def delay(direction, data, fr):
        return rng.uniform(0.0, 0.05) if is_full(fr) else 0.0

    peer = await make_peer(drop_hook=drop, delay_hook=delay)
    opts = CallOptions(called_number=DUT_NODE, username=LINK_CLIENT[0], secret=LINK_CLIENT[1],
                       calling_number="0", calling_name="CONFLOSS")
    res = None
    for _ in range(3):  # a lost token round trip may need a fresh attempt
        call, res = await peer.call(dut.addr, opts, timeout=15)
        if res.outcome == "accepted":
            break
    assert res is not None and res.outcome == "accepted", res
    assert await call.wait_answered(10)
    answered = 0
    for i in range(30):
        if await call.ping(timeout=6) is not None:
            answered += 1
        call.send_text(f"rel-01 {i}")
        if await call.lagrq(timeout=6) is not None:
            answered += 1
    await asyncio.sleep(4.0)
    details["exchanges_answered"] = answered
    details["stats"] = dict(call.stats)
    details["peer_counters"] = dict(peer.counters)
    details["anomalies"] = call.anomalies
    details["outstanding_after_settle"] = len(call.outstanding)
    assert not call.is_down, f"call dropped: {call.end_reason}"
    assert answered == 60, f"only {answered}/60 PING/LAGRQ answered"
    assert call.stats["tx_retransmit"] + call.stats.get("tx_retransmit_vnak", 0) > 0, "no loss exercised"
    assert not call.outstanding, "frames still unacknowledged after settling (desync)"
    st = await dut.status()
    assert len(st["legs"]) == 1
    details["dut_jitter"] = st["legs"][0]["jitter"]
    assert await call.hangup(timeout=8)


def _tone_runs(rx) -> tuple[int, int]:
    """For received audio ``rx`` [(ts, payload)]: (frames from the first to the
    last loud frame, longest run of quiet or missing frames inside that span)."""
    frames = sorted({ts: p for ts, p in rx}.items())
    loud = []
    for ts, p in frames:
        s = ulaw_decode(p)
        loud.append((ts, (sum(x * x for x in s) / max(1, len(s))) ** 0.5 > 500))
    idx = [i for i, (_, is_loud) in enumerate(loud) if is_loud]
    if not idx:
        return 0, 0
    span = loud[idx[0]: idx[-1] + 1]
    run = best = 0
    prev = None
    for ts, is_loud in span:
        if prev is not None and ts - prev > 20:
            run += (ts - prev) // 20 - 1  # missing frames count as quiet
            best = max(best, run)
        run = 0 if is_loud else run + 1
        best = max(best, run)
        prev = ts
    return len(span), best


@pytest.mark.scenario("REL-02")
async def test_REL_02_mini_frame_timestamp_wrap(make_dut, make_peer, details):
    """Mini-frame timestamps wrap at 65536 ms in both directions without an
    audio gap over 40 ms: (a) a talker whose call clock starts 1 s before the
    wrap; (b) the DUT's own outbound clock crossing 65.536 s on the listener's
    call."""
    dut = make_dut()
    peer = await make_peer()
    listener = await client_call(peer, dut, user=LINK_CLIENT_NOCMD)
    listener_t0 = asyncio.get_running_loop().time()
    talker = await client_call(peer, dut, initial_ts_ms=0x10000 - 1000)
    # (a) inbound wrap.
    n0 = len(listener.rx_audio)
    await talker.send_tone(1000, 3.0)
    await asyncio.sleep(1.0)
    rx_a = listener.rx_audio[n0:]
    full_ts = talker.tx_voice_full_ts
    details["a_talker_full_voice_ts"] = full_ts[:4]
    assert any(ts >= 0x10000 for ts in full_ts) and any(ts < 0x10000 for ts in full_ts), \
        "talker did not cross the 16-bit wrap"
    span_a, gap_a = _tone_runs(rx_a)
    details["a"] = {"frames": len(rx_a), "span": span_a, "longest_quiet_frames": gap_a,
                    "ts_gaps_over_40ms": _gaps(rx_a)}
    assert span_a > 120 and gap_a < 2 and not _gaps(rx_a)
    # (b) the DUT's outbound timestamps on the listener's call wrap at 65.536 s.
    wait = 64.0 - (asyncio.get_running_loop().time() - listener_t0)
    if wait > 0:
        await asyncio.sleep(wait)
    n0 = len(listener.rx_audio)
    w0 = listener.rx_ts_wraps
    await talker.send_tone(1000, 3.0)
    await asyncio.sleep(1.0)
    rx_b = listener.rx_audio[n0:]
    span_b, gap_b = _tone_runs(rx_b)
    details["b"] = {"frames": len(rx_b), "span": span_b, "longest_quiet_frames": gap_b,
                    "listener_wraps": listener.rx_ts_wraps - w0, "ts_gaps_over_40ms": _gaps(rx_b),
                    "first_ts": rx_b[0][0] if rx_b else None, "last_ts": rx_b[-1][0] if rx_b else None}
    assert rx_b and rx_b[0][0] < 0x10000 <= rx_b[-1][0], "DUT's outbound clock did not cross the wrap"
    assert span_b > 120 and gap_b < 2 and not _gaps(rx_b)
    assert await talker.hangup() and await listener.hangup()


def _gaps(rx) -> list[tuple[int, int]]:
    ts = sorted({t for t, _ in rx})
    return [(a, b) for a, b in zip(ts, ts[1:]) if b - a > 40]


# ---------------------------------------------------------------------------
# COD: codecs other than mu-law
# ---------------------------------------------------------------------------


def _fmt(f: FullFrame, ie: int) -> int | None:
    v = f.ies.get(ie)
    return int.from_bytes(v, "big") if v and len(v) == 4 else None


def _tone_of(pcm: list[int]) -> dict:
    """Dominant frequency, its share of the energy and the RMS of the
    frames louder than ASL3's digital silence (RMS 500)."""
    loud = []
    for i in range(0, len(pcm) - 159, 160):
        f = pcm[i:i + 160]
        if (sum(v * v for v in f) / 160) ** 0.5 > 500:
            loud += f
    if len(loud) < 1600:
        return {"loud_samples": len(loud)}
    mid = loud[400:-400] if len(loud) > 2400 else loud
    return {"loud_samples": len(loud), "dominant_hz": dominant_frequency(mid),
            "fraction_1k": round(tone_fraction(mid, 1000), 3),
            "rms": round((sum(v * v for v in mid) / len(mid)) ** 0.5)}


def _voice_on(pkts, src, dst, call: int) -> list[tuple[int | None, bytes]]:
    """(format of a full VOICE frame or None for a mini frame, payload) on one
    call, in pcap order, retransmissions left out."""
    out = []
    for _, s, d, f in pkts:
        if s != src or d != dst:
            continue
        if isinstance(f, MiniFrame) and f.src_call == call:
            out.append((None, f.payload))
        elif (isinstance(f, FullFrame) and f.src_call == call and f.frametype == FrameType.VOICE
              and not f.retransmit):
            out.append((f.subclass, f.payload))
    return out


# The DUT (asterism-host, default features) offers mu-law, then ADPCM, then GSM.
DUT_CAPABILITY = 0x04 | 0x20 | 0x02


async def _codec_with_asl3(make_dut, make_peer, asl3, details, codec: str, fmt: int,
                           frame_bytes: int, decoder) -> None:
    """ASL3 limited to one codec links to the DUT, and the DUT to it: both
    calls use ``fmt`` (the DUT still names mu-law as its FORMAT), and a 1 kHz
    tone crosses each way: ASL3 -> a mu-law client on the DUT, and the client
    -> ASL3 (decoded from the DUT's pcap with ``decoder()``, the harness's
    own bit-exact decoder, state carried from the start of the call)."""
    tone = await asl3.write_test_tone()
    await asl3.codec_only(codec)
    try:
        dut = make_dut(nodes=asl3_table())
        peer = await make_peer()
        call = await client_call(peer, dut)
        asl3_addr = _asl3_addr()

        # 1. ASL3 1998 links in, offering ``codec`` only.
        t_in = time.time()
        await asl3.fun("1998", "*31997")
        leg = await wait_leg(dut, "1998", 8.0, outbound=False)
        assert leg is not None, f"ASL3's link did not come up: {await dut.status()}"
        assert await wait_quiet(dut, [leg["leg"]]), "ASL3 kept transmitting for 60 s"
        n0 = len(call.rx_audio)
        await asl3.playback("1998", tone)
        await wait_burst(dut, leg["leg"])
        await asyncio.sleep(0.5)
        heard_in = _tone_of([s for _, p in call.rx_audio[n0:] for s in ulaw_decode(p)])
        details["inbound_client_heard"] = heard_in
        # The client talks: the DUT encodes it for ASL3.
        t_talk = time.time()
        await call.send_tone(1000, 2.0)
        await asyncio.sleep(0.5)
        await flushed(dut)
        pkts = dut_packets(dut, t_in - 0.5)
        new = next(f for _, s, d, f in pkts if s == asl3_addr and isinstance(f, FullFrame)
                   and f.is_iax(IaxSubclass.NEW) and not f.retransmit and IE.CALLTOKEN in f.ies
                   and f.ies.get(IE.CALLTOKEN))
        accept = next(f for _, s, d, f in pkts if s == dut.addr and d == asl3_addr
                      and isinstance(f, FullFrame) and f.is_iax(IaxSubclass.ACCEPT))
        from_asl3 = _voice_on(pkts, asl3_addr, dut.addr, new.src_call)
        to_asl3 = _voice_on(pkts, dut.addr, asl3_addr, leg["leg"])
        st = decoder()
        decoded = [st.decode(p) for _, p in to_asl3]  # state runs from the call's start
        talk_from = [t for t, s, d, f in pkts if s == dut.addr and d == asl3_addr
                     and ((isinstance(f, MiniFrame) and f.src_call == leg["leg"])
                          or (isinstance(f, FullFrame) and f.src_call == leg["leg"]
                              and f.frametype == FrameType.VOICE and not f.retransmit))]
        talk_pcm = [s for t, x in zip(talk_from, decoded) if t >= t_talk for s in x]
        details["inbound"] = {
            "asl3_new_capability": _fmt(new, IE.CAPABILITY), "asl3_new_format": _fmt(new, IE.FORMAT),
            "dut_accept_format": _fmt(accept, IE.FORMAT),
            "asl3_voice_formats": sorted({f for f, _ in from_asl3 if f is not None}),
            "asl3_payload_sizes": sorted({len(p) for _, p in from_asl3}),
            "dut_voice_formats": sorted({f for f, _ in to_asl3 if f is not None}),
            "dut_payload_sizes": sorted({len(p) for _, p in to_asl3}),
            "client_tone_at_asl3": _tone_of(talk_pcm),
        }
        d = details["inbound"]
        assert d["asl3_new_capability"] == fmt, f"ASL3 was not limited to {codec}"
        assert d["dut_accept_format"] == fmt
        assert d["asl3_voice_formats"] == [fmt] and d["asl3_payload_sizes"] == [frame_bytes]
        assert d["dut_voice_formats"] == [fmt] and d["dut_payload_sizes"] == [frame_bytes]
        assert abs(heard_in.get("dominant_hz", 0) - 1000) <= 20 and heard_in["fraction_1k"] > 0.8, \
            f"ASL3's {codec} tone did not reach the client as 1 kHz"
        ct = d["client_tone_at_asl3"]
        assert abs(ct.get("dominant_hz", 0) - 1000) <= 20 and ct["fraction_1k"] > 0.8, \
            f"the client's tone did not reach ASL3 as 1 kHz {codec}"

        await asl3.fun("1998", "*11997")
        assert await wait_gone(dut, "1998", 8.0)

        # 2. The DUT links out to 1998: it offers mu-law and its codecs, ASL3 picks ``codec``.
        t_out = time.time()
        dut.cmd("connect 1998")
        leg = await wait_leg(dut, "1998", 6.0, outbound=True)
        assert leg is not None, f"link to ASL3 not up: {await dut.status()}"
        assert await wait_quiet(dut, [leg["leg"]]), "ASL3 kept transmitting for 60 s"
        n0 = len(call.rx_audio)
        await asl3.playback("1998", tone)
        await wait_burst(dut, leg["leg"])
        await asyncio.sleep(0.5)
        heard_out = _tone_of([s for _, p in call.rx_audio[n0:] for s in ulaw_decode(p)])
        await flushed(dut)
        pkts = dut_packets(dut, t_out - 0.5)
        news = [f for _, s, d, f in pkts if s == dut.addr and d == asl3_addr and isinstance(f, FullFrame)
                and f.is_iax(IaxSubclass.NEW)]
        accept = next(f for _, s, d, f in pkts if s == asl3_addr and isinstance(f, FullFrame)
                      and f.is_iax(IaxSubclass.ACCEPT) and f.dst_call == leg["leg"])
        from_asl3 = _voice_on(pkts, asl3_addr, dut.addr, accept.src_call)
        details["outbound"] = {
            "dut_new_format": _fmt(news[-1], IE.FORMAT), "dut_new_capability": _fmt(news[-1], IE.CAPABILITY),
            "asl3_accept_format": _fmt(accept, IE.FORMAT),
            "asl3_voice_formats": sorted({f for f, _ in from_asl3 if f is not None}),
            "client_heard": heard_out,
        }
        d = details["outbound"]
        assert d["dut_new_format"] == 0x04, "the DUT must still prefer mu-law"
        assert d["dut_new_capability"] == DUT_CAPABILITY
        assert d["asl3_accept_format"] == fmt and d["asl3_voice_formats"] == [fmt]
        assert abs(heard_out.get("dominant_hz", 0) - 1000) <= 20 and heard_out["fraction_1k"] > 0.8
        dut.cmd("disconnect 1998")
        await wait_gone(dut, "1998", 8.0)
    finally:
        await asl3.restore_codecs()


@pytest.mark.scenario("COD-01")
async def test_COD_01_adpcm_with_asl3(make_dut, make_peer, asl3, details):
    """ASL3 limited to ADPCM (format 0x20, 80-byte frames) both ways; see
    :func:`_codec_with_asl3`."""
    await _codec_with_asl3(make_dut, make_peer, asl3, details, "adpcm", 0x20, 80, AdpcmState)


@pytest.mark.scenario("COD-02")
async def test_COD_02_gsm_with_asl3(make_dut, make_peer, asl3, details):
    """ASL3 limited to GSM (format 0x2, 33-byte frames) both ways; see
    :func:`_codec_with_asl3`."""
    await _codec_with_asl3(make_dut, make_peer, asl3, details, "gsm", 0x02, 33, GsmDecoder)
