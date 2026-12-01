"""Client role against server role on 127.0.0.1."""

from __future__ import annotations

import asyncio
import json
import wave

from asterism_conformance import iax2
from asterism_conformance.iax2 import IE, FrameType, FullFrame, IaxSubclass, decode_frame
from asterism_conformance.peer import ServerConfig, Timing
from asterism_conformance.trace import read_pcap
from selftest_helpers import DEMO_SECRET, DEMO_USER, client_opts


def _frames(trace, direction, peer, name):
    return [r for r in trace.frames(direction) if r.get("peer") == peer and r.get("name") == name]


async def test_happy_path(make_server, make_client, trace):
    server = await make_server()
    client = await make_client()
    call, res = await client.call(server.address, client_opts())
    assert res.outcome == "accepted", res
    assert res.authreq, "server should have challenged with MD5"
    assert res.token, "client should have been through the CALLTOKEN exchange"

    # CALLTOKEN came from call number 0 (stateless), then NEW was re-sent with the token
    ct = _frames(trace, "rx", "client", "CALLTOKEN")
    assert len(ct) == 1 and ct[0]["src"] == 0 and ct[0]["dst"] == call.local_callno
    news = _frames(trace, "tx", "client", "NEW")
    assert [n["ies"][-1]["len"] for n in news] == [0, len(res.token)]
    assert news[0]["ies"][0]["name"] == "VERSION"  # VERSION first (RFC 6.2.2)

    assert await call.wait_answered(3)
    assert call.ringing and call.control_events[:2] == ["RINGING", "ANSWER"]

    sent = await call.send_tone(1000, 0.5)
    assert sent == 25
    await call.send_dtmf("123#", mode="rfc", duration=0.02, gap=0.02)
    await call.send_dtmf("9", mode="begin_end", duration=0.02, gap=0.02)
    call.send_text("hello from the harness")
    rtt = await call.ping()
    lag = await call.lagrq()
    assert rtt is not None and rtt < 0.5
    assert lag is not None and 0 <= lag < 500

    # PONG / LAGRP echo the request timestamps (RFC 9.1, 9.2)
    ping = _frames(trace, "tx", "client", "PING")[-1]
    pong = _frames(trace, "rx", "client", "PONG")[-1]
    assert pong["ts"] == ping["ts"]
    lagrq = _frames(trace, "tx", "client", "LAGRQ")[-1]
    assert _frames(trace, "rx", "client", "LAGRP")[-1]["ts"] == lagrq["ts"]

    assert await call.hangup() is True
    assert call.is_down

    srv_call = server.server_logic.calls[-1]
    await srv_call.wait_until(lambda: srv_call.is_down, 2)
    assert srv_call.end_reason == "remote hangup"
    assert srv_call.username == DEMO_USER and srv_call.called_number == "123456"
    assert srv_call.new_ies.get_str(IE.CALLING_NAME) == "Conformance Client"
    assert srv_call.dtmf_digits() == "123#9"
    assert ("begin", "9") in srv_call.rx_dtmf
    assert srv_call.rx_text == ["hello from the harness"]
    assert len(srv_call.rx_audio) >= 24
    assert srv_call.stats["rx_mini"] >= 20 and call.stats["tx_voice_full"] == 1
    # echo came back
    assert len(call.rx_audio) >= 20
    assert not srv_call.anomalies and not call.anomalies
    assert server.server_logic.counters["auth_ok"] == 1


async def test_late_duplicate_calltoken_is_ignored(make_server, make_client, trace):
    """Issue #58. The first CALLTOKEN arrives after the client's
    retransmission timer, so the client re-sends its empty NEW and gets a
    second CALLTOKEN; the late one lands after the client has sent its NEW
    with the token. Its source call number (1 here, as ASL3 and Asterism
    send) must not become the call's remote call number, or the AUTHREP goes
    to call 1 and the server answers INVAL."""
    server = await make_server(ServerConfig(users={DEMO_USER: DEMO_SECRET}, stateless_src_call=1))
    loop = asyncio.get_running_loop()
    arrive_at: list[float] = []

    def stalled_server(direction, _data, fr):
        # Like a server that stalled past the client's retransmission timer
        # (FAST.initial_rto is 0.1 s) and then answered both queued empty
        # NEWs at once: every CALLTOKEN arrives at the same moment.
        if direction == "rx" and isinstance(fr, FullFrame) and fr.is_iax(IaxSubclass.CALLTOKEN):
            if not arrive_at:
                arrive_at.append(loop.time() + 0.25)
            return max(0.0, arrive_at[0] - loop.time())
        return 0.0

    client = await make_client(delay_hook=stalled_server)
    call, res = await client.call(server.address, client_opts())
    await asyncio.sleep(0.4)  # the delayed CALLTOKEN is processed by now
    assert len(_frames(trace, "tx", "client", "NEW")) >= 3, "expected the empty NEW to be re-sent"
    assert len(_frames(trace, "rx", "client", "CALLTOKEN")) == 2, "expected the duplicate CALLTOKEN"
    assert res.outcome == "accepted", res
    assert call.answered or await call.wait_answered(2)
    assert not call.is_down, "call torn down after the late CALLTOKEN"
    assert call.remote_callno not in (0, 1)
    assert await call.hangup()


async def test_md5_wrong_secret_rejected(make_server, make_client):
    server = await make_server()
    client = await make_client()
    call, res = await client.call(server.address, client_opts(secret="not-the-secret"))
    assert res.outcome == "rejected" and res.authreq
    assert res.cause == "Authentication failed"
    assert server.server_logic.counters["auth_fail"] == 1
    srv = server.server_logic.calls[-1]
    await srv.wait_until(lambda: srv.is_down, 2)
    assert srv.is_down and not srv.answered


async def test_md5_unknown_user_rejected(make_server, make_client):
    server = await make_server()
    client = await make_client()
    _, res = await client.call(server.address, client_opts(username="nobody-here"))
    assert res.outcome == "rejected" and res.authreq  # challenged anyway: no user enumeration


async def test_missing_token_rejected_statelessly(make_server, make_client, trace):
    server = await make_server()
    client = await make_client()
    call, res = await client.call(server.address, client_opts(token_mode="omit"), timeout=3)
    assert res.outcome == "rejected"
    assert res.cause == "CALLTOKEN support required"
    rej = _frames(trace, "rx", "client", "REJECT")
    assert len(rej) == 1 and rej[0]["src"] == 0  # no call number allocated
    assert server.server_logic.counters["calls_allocated"] == 0
    # client ACKed the REJECT (RFC 6.2.4) with destination 0
    acks = [r for r in _frames(trace, "tx", "client", "ACK") if r["dst"] == 0]
    assert acks


async def test_empty_token_gets_calltoken_and_no_state(make_server, make_client, trace):
    server = await make_server()
    client = await make_client()
    tok = await client.fetch_token(server.address, client_opts())
    assert tok
    await asyncio.sleep(0.6)  # a stateful server would retransmit by now
    assert len(_frames(trace, "tx", "server", "CALLTOKEN")) == 1
    assert server.server_logic.counters["calls_allocated"] == 0
    assert not server.calls


async def test_stale_token_dropped(make_server, make_client, trace):
    server = await make_server(ServerConfig(users={DEMO_USER: DEMO_SECRET}, token_lifetime=0.3))
    client = await make_client()
    tok = await client.fetch_token(server.address, client_opts())
    await asyncio.sleep(0.5)
    _, res = await client.call(server.address, client_opts(token_mode="override", token_override=tok), timeout=1.5)
    assert res.outcome == "timeout"  # invalid token: drop, no response (Digium doc 3.2)
    assert server.server_logic.counters["token_invalid"] >= 1
    assert server.server_logic.counters["calls_allocated"] == 0


async def test_token_from_other_source_dropped(make_server, make_client):
    server = await make_server()
    a = await make_client(name="client-a")
    b = await make_client(name="client-b")
    tok = await a.fetch_token(server.address, client_opts())
    _, res = await b.call(server.address, client_opts(token_mode="override", token_override=tok), timeout=1.5)
    assert res.outcome == "timeout"
    assert server.server_logic.counters["token_invalid"] >= 1
    # the same token still works from its own source within its lifetime
    _, res2 = await a.call(server.address, client_opts(token_mode="override", token_override=tok))
    assert res2.outcome == "accepted"


async def test_garbage_token_dropped(make_server, make_client):
    server = await make_server()
    client = await make_client()
    _, res = await client.call(server.address, client_opts(token_mode="override", token_override=b"junk"), timeout=1.5)
    assert res.outcome == "timeout"
    assert server.server_logic.counters["token_invalid"] >= 1


async def test_answer_before_ringing_and_open_auth(make_server, make_client):
    server = await make_server(ServerConfig(auth="open", answer="answer_ringing"))
    client = await make_client()
    call, res = await client.call(server.address, client_opts(username=None, secret=None))
    assert res.outcome == "accepted" and not res.authreq
    assert await call.wait_answered(2)
    await call.wait_until(lambda: call.ringing, 1)
    assert call.control_events[:2] == ["ANSWER", "RINGING"]
    assert await call.hangup()


async def test_auth_none_rejects_after_token_check(make_server, make_client, trace):
    server = await make_server(ServerConfig(auth="none"))
    client = await make_client()
    for opts in (client_opts(), client_opts(username="radio", secret=None)):
        _, res = await client.call(server.address, opts)
        assert res.outcome == "rejected" and res.token and not res.authreq
    assert server.server_logic.counters["calltoken_sent"] == 2


async def test_retransmission_under_loss(make_server, make_client, trace):
    seen: dict[str, int] = {}

    def first_only(peer_name, names):
        def hook(direction, data, fr):
            if direction != "tx" or not isinstance(fr, FullFrame):
                return False
            name = fr.name
            if name == "NEW":
                tok = fr.ies.get(IE.CALLTOKEN)
                name = "NEW+token" if tok else "NEW"
            if name in names:
                key = f"{peer_name}:{name}"
                seen[key] = seen.get(key, 0) + 1
                return seen[key] == 1  # drop the first transmission only
            return False
        return hook

    timing = Timing(initial_rto=0.08, min_rto=0.05, max_retries=8)
    server = await make_server(timing=timing, loss=0.15, seed=7,
                               drop_hook=first_only("server", {"AUTHREQ", "ACCEPT", "CONTROL_ANSWER"}))
    client = await make_client(timing=timing, loss=0.15, seed=11,
                               drop_hook=first_only("client", {"NEW+token", "AUTHREP", "DTMF_5"}))
    call, res = await client.call(server.address, client_opts())
    assert res.outcome == "accepted", res
    assert await call.wait_answered(5)
    await call.send_dtmf("0123456789", duration=0.01, gap=0.01)
    srv = server.server_logic.calls[-1]
    assert await srv.wait_until(lambda: len(srv.dtmf_digits()) >= 10, 10)
    assert srv.dtmf_digits() == "0123456789"  # every digit exactly once, in order
    assert await call.hangup(timeout=10)

    retx = [r for r in trace.frames("tx") if r.get("r")]
    names = {(r["peer"], r["name"]) for r in retx}
    for want in [("client", "NEW"), ("client", "AUTHREP"), ("server", "AUTHREQ"),
                 ("server", "ACCEPT"), ("server", "CONTROL_ANSWER"), ("client", "DTMF_5")]:
        assert want in names, f"expected a retransmission of {want}"
    assert client.counters["tx_dropped"] + client.counters["rx_dropped"] > 0


async def test_vnak_triggers_retransmission(make_server, make_client, trace):
    dropped = []

    def drop_first_dtmf4(direction, data, fr):
        if direction == "tx" and isinstance(fr, FullFrame) and fr.name == "DTMF_4" and not dropped:
            dropped.append(fr)
            return True
        return False

    slow = Timing(initial_rto=2.0, min_rto=2.0)  # timer alone would take 2 s
    server = await make_server()
    client = await make_client(timing=slow, drop_hook=drop_first_dtmf4)
    call, res = await client.call(server.address, client_opts())
    assert res.accepted and await call.wait_answered(3)
    await call.send_dtmf("456", duration=0.01, gap=0.01)
    srv = server.server_logic.calls[-1]
    assert await srv.wait_until(lambda: srv.dtmf_digits() == "456", 1.5), srv.dtmf_digits()
    assert srv.stats["rx_gap"] >= 1 and srv.stats["tx_vnak"] >= 1
    assert call.stats["rx_vnak"] >= 1 and call.stats["tx_retransmit_vnak"] >= 1
    await call.hangup()


async def test_retransmit_limit_tears_down(make_server, make_client):
    blackhole = {"on": False}

    def hook(direction, data, fr):
        return blackhole["on"] and direction == "rx"

    server = await make_server(drop_hook=hook)
    client = await make_client(timing=Timing(initial_rto=0.05, min_rto=0.05, max_retries=4))
    call, res = await client.call(server.address, client_opts())
    assert res.accepted and await call.wait_answered(3)
    blackhole["on"] = True
    await call.send_dtmf("1", duration=0.01, gap=0.0)
    assert await call.wait_until(lambda: call.is_down, 5)
    assert call.end_reason.startswith("retransmit limit")
    assert call.stats["tx_retransmit"] == 4


async def _wrap_call(make_server, make_client, drop_full_at_wrap: bool):
    def hook(direction, data, fr):
        # drop the first transmission of the full VOICE frame sent at the 16-bit wrap
        return (drop_full_at_wrap and direction == "tx" and isinstance(fr, FullFrame)
                and fr.frametype == FrameType.VOICE and fr.timestamp >= 0x10000 and not fr.retransmit)

    server = await make_server(ServerConfig(auth="open", media="none"))
    client = await make_client(drop_hook=hook)
    call, res = await client.call(server.address, client_opts(initial_ts_ms=64_700))
    assert res.accepted and await call.wait_answered(3)
    await call.send_tone(800, 1.6)
    srv = server.server_logic.calls[-1]
    await asyncio.sleep(0.1)
    await call.hangup()
    return call, srv


async def test_mini_frame_timestamp_wrap(make_server, make_client):
    call, srv = await _wrap_call(make_server, make_client, drop_full_at_wrap=False)
    # sender: full VOICE frame at the start and again when the 16-bit timestamp wrapped
    assert len(call.tx_voice_full_ts) == 2
    assert call.tx_voice_full_ts[0] < 0x10000 <= call.tx_voice_full_ts[1]
    ts = sorted({t for t, _ in srv.rx_audio})
    assert ts[0] < 0x10000 < ts[-1]
    assert srv.rx_gaps(20) == []  # continuous across the wrap: no gap > 20 ms (REL-02 asks <= 40)


async def test_mini_frame_timestamp_wrap_without_full_frame(make_server, make_client):
    call, srv = await _wrap_call(make_server, make_client, drop_full_at_wrap=True)
    ts = sorted({t for t, _ in srv.rx_audio})
    assert ts[0] < 0x10000 < ts[-1]
    assert srv.rx_ts_wraps >= 1  # receiver inferred the wrap from mini frames alone
    assert srv.rx_gaps(40) == []


async def test_tone_through_echo(make_server, make_client, tmp_path):
    server = await make_server(ServerConfig(users={DEMO_USER: DEMO_SECRET}, media="echo"))
    client = await make_client()
    call, res = await client.call(server.address, client_opts())
    assert res.accepted and await call.wait_answered(3)
    await call.send_tone(1000, 1.0)
    await asyncio.sleep(0.2)
    await call.hangup()
    wav = call.write_wav(tmp_path / "echo.wav")
    with wave.open(str(wav)) as w:
        assert w.getframerate() == 8000 and w.getsampwidth() == 2
        raw = w.readframes(w.getnframes())
    import struct
    pcm = list(struct.unpack(f"<{len(raw) // 2}h", raw))
    assert len(pcm) >= 7000
    seg = pcm[800:4000]
    assert abs(iax2.dominant_frequency(seg) - 1000) <= 10
    assert iax2.tone_fraction(seg, 1000) > 0.8


async def test_server_plays_tone(make_server, make_client):
    server = await make_server(ServerConfig(auth="open", media="tone", tone_hz=1400))
    client = await make_client()
    call, res = await client.call(server.address, client_opts(username=None, secret=None))
    assert res.accepted and await call.wait_answered(3)
    await asyncio.sleep(0.8)
    await call.hangup()
    pcm = call.rx_pcm()
    assert len(pcm) >= 4000
    seg = pcm[400:3600]
    assert abs(iax2.dominant_frequency(seg) - 1400) <= 10


async def test_server_records_wav(make_server, make_client, tmp_path):
    server = await make_server(ServerConfig(auth="open", media="none", record_dir=tmp_path / "rec"))
    client = await make_client()
    call, res = await client.call(server.address, client_opts(username=None, secret=None))
    assert res.accepted and await call.wait_answered(3)
    await call.send_tone(600, 0.6)
    await call.hangup()
    await asyncio.sleep(0.1)
    wavs = list((tmp_path / "rec").glob("*.wav"))
    assert len(wavs) == 1
    with wave.open(str(wavs[0])) as w:
        import struct
        raw = w.readframes(w.getnframes())
    pcm = list(struct.unpack(f"<{len(raw) // 2}h", raw))
    assert abs(iax2.dominant_frequency(pcm[400:4000]) - 600) <= 10


async def test_inval_after_hangup(make_server, make_client):
    server = await make_server()
    client = await make_client()
    call, res = await client.call(server.address, client_opts())
    assert res.accepted and await call.wait_answered(3)
    remote = call.remote_callno
    await call.hangup()
    # poke the dead call with a fresh full frame; RFC 6.2.5 says INVAL
    stale = FullFrame(call.local_callno, remote, call.ts_now(), call.oseqno, call.iseqno,
                      FrameType.IAX, IaxSubclass.PING)
    n = len(client.raw_rx)
    client.send_raw(stale.encode(), server.address)
    for _ in range(50):
        await asyncio.sleep(0.01)
        replies = [decode_frame(d) for _, _, d in list(client.raw_rx)[n:]]
        if any(isinstance(f, FullFrame) and f.is_iax(IaxSubclass.INVAL) for f in replies):
            break
    else:
        raise AssertionError("no INVAL for a frame on a hung-up call")


async def test_trace_jsonl_and_pcap_agree(make_server, make_client, trace):
    server = await make_server()
    client = await make_client()
    call, res = await client.call(server.address, client_opts())
    assert res.accepted and await call.wait_answered(3)
    await call.send_tone(1000, 0.2)
    await call.hangup()
    server_addr = server.address
    await client.close()
    await server.close()
    trace.close()
    lines = [json.loads(line) for line in trace.jsonl_path.read_text().splitlines()]
    frames = [r for r in lines if r["ev"] == "frame" and not r.get("dropped")]
    assert frames and all("dir" in r and "kind" in r for r in frames)
    pkts = read_pcap(trace.pcap_path)
    assert len(pkts) == len(frames)
    first = decode_frame(pkts[0][3])
    assert isinstance(first, FullFrame) and first.is_iax(IaxSubclass.NEW)
    assert pkts[0][2] == server_addr


async def test_delay_hook_reorders_but_call_survives(make_server, make_client):
    """delay_hook (used by REL-01) delays datagrams; reordered DTMF still
    arrives exactly once and in order."""
    import random

    rng = random.Random(3)

    def jitter(direction, data, fr):
        return rng.uniform(0.0, 0.05) if isinstance(fr, FullFrame) else 0.0

    server = await make_server()
    client = await make_client(delay_hook=jitter)
    call, res = await client.call(server.address, client_opts())
    assert res.outcome == "accepted", res
    assert await call.wait_answered(5)
    await call.send_dtmf("0123456789", duration=0.005, gap=0.005)
    srv = server.server_logic.calls[-1]
    assert await srv.wait_until(lambda: len(srv.dtmf_digits()) >= 10, 10)
    assert srv.dtmf_digits() == "0123456789"
    assert client.counters["tx_delayed"] > 0 and client.counters["rx_delayed"] > 0
    assert await call.hangup(timeout=5)
