"""Conformance scenarios against a device under test (see conftest.py for env vars).

Scenario IDs come from the scenario catalog in docs/conformance.md.
HAR-CALL-01 is a harness-local smoke scenario.
"""

from __future__ import annotations

import asyncio

import pytest

from asterism_conformance.iax2 import IE, AuthMethod, FullFrame, IaxSubclass
from asterism_conformance.peer import CallOptions

pytestmark = pytest.mark.asyncio


def _opts(creds, **kw) -> CallOptions:
    base = dict(called_number=creds.node, username=creds.user, secret=creds.secret,
                calling_number="5550100", calling_name="Asterism Conformance")
    base.update(kw)
    return CallOptions(**base)


def _calltoken_frames(call) -> list[FullFrame]:
    return [f for f in call.rx_frames if f.is_iax(IaxSubclass.CALLTOKEN)]


@pytest.mark.scenario("TOK-02")
async def test_TOK_02_inbound_new_without_token(dut, creds, client_peer, details):
    """Inbound NEW without a token: DUT answers CALLTOKEN and allocates no call state.

    Pass criteria (the catalog's, made concrete with Digium's "IAX2 Security" doc):
      a) NEW with an empty CALLTOKEN IE -> exactly one CALLTOKEN addressed to
         our call number, carrying a non-empty token; nothing else follows for
         that call (no retransmission, no AUTHREQ/ACCEPT) for 3 s.
      b) NEW with no CALLTOKEN IE at all -> never AUTHREQ/ACCEPT. A REJECT or
         silence both pass.
      c) NEW carrying an invalid token -> never AUTHREQ/ACCEPT. Digium's doc
         says "drop it and not respond"; the ASL3 reference peer was observed
         to send REJECT instead. Both pass; which one is recorded.

    Informational only (recorded in details, not pass/fail): the source call
    number of the CALLTOKEN and of a REJECT. Digium's doc says CALLTOKEN "MUST
    be sent with a source call number of 0", but the ASL3 reference peer was
    observed sending 1, and the same doc tells clients to ignore it.
    """
    # a) empty IE
    call, res = await client_peer.call(dut, _opts(creds, token_mode="empty_only"), timeout=5)
    details["a_outcome"] = res.outcome
    assert res.outcome == "calltoken", f"expected CALLTOKEN in reply to NEW with empty CALLTOKEN IE, got {res.outcome}"
    cts = _calltoken_frames(call)
    assert len(cts) == 1, f"expected exactly one CALLTOKEN, got {len(cts)}"
    ct = cts[0]
    details["token_len"] = len(res.token or b"")
    details["calltoken_src_call"] = ct.src_call
    details["calltoken_header"] = {"ts": ct.timestamp, "oseq": ct.oseqno, "iseq": ct.iseqno}
    assert ct.dst_call == call.local_callno
    assert res.token, "CALLTOKEN carried an empty token"
    n = len(call.rx_frames)
    await asyncio.sleep(3.0)
    extra = [f.name for f in call.rx_frames[n:]]
    details["a_after_calltoken"] = extra
    assert not extra, f"DUT kept talking to an unvalidated call (state allocated?): {extra}"

    # b) no IE
    call_b, res_b = await client_peer.call(dut, _opts(creds, token_mode="omit"), timeout=4)
    details["b_outcome"] = res_b.outcome
    names_b = [f.name for f in call_b.rx_frames]
    details["b_frames"] = names_b
    assert not call_b.authreq_seen and "ACCEPT" not in names_b, f"tokenless NEW progressed: {names_b}"
    rejects = [f for f in call_b.rx_frames if f.is_iax(IaxSubclass.REJECT)]
    details["b_reject_src_calls"] = [r.src_call for r in rejects]
    details["b_reject_causes"] = [r.ies.get_str(IE.CAUSE) for r in rejects]
    assert res_b.outcome in ("rejected", "timeout"), res_b

    # c) invalid token
    call_c, res_c = await client_peer.call(
        dut, _opts(creds, token_mode="override", token_override=b"0:not-a-valid-token"), timeout=3)
    names_c = [f.name for f in call_c.rx_frames]
    details["c_frames"] = names_c
    assert not call_c.authreq_seen and "ACCEPT" not in names_c, f"NEW with an invalid token progressed: {names_c}"
    assert res_c.outcome in ("timeout", "rejected"), res_c


@pytest.mark.scenario("CLI-01")
async def test_CLI_01_md5_client(dut, creds, client_peer, details):
    """IAX client with MD5: accepted with the right secret, rejected with a wrong one."""
    if not (creds.user and creds.secret):
        pytest.skip("ASTERISM_DUT_USER / ASTERISM_DUT_SECRET not set")
    call, res = await client_peer.call(dut, _opts(creds), timeout=10)
    details["right_outcome"] = res.outcome
    assert res.token, "no CALLTOKEN exchange happened"
    assert res.authreq, "DUT accepted/handled the client without an MD5 challenge"
    methods = [f.ies.get_int(IE.AUTHMETHODS) for f in call.rx_frames if f.is_iax(IaxSubclass.AUTHREQ)]
    details["authmethods"] = methods
    assert methods and methods[0] & AuthMethod.MD5, f"AUTHREQ did not offer MD5: {methods}"
    assert res.outcome == "accepted", f"right secret not accepted: {res}"
    await call.wait_answered(5)
    assert await call.hangup(), "HANGUP not acknowledged"

    bad, res_bad = await client_peer.call(dut, _opts(creds, secret=creds.secret + "-wrong"), timeout=10)
    details["wrong_outcome"] = res_bad.outcome
    details["wrong_cause"] = res_bad.cause
    assert res_bad.outcome == "rejected", f"wrong secret must be REJECTed, got {res_bad}"


@pytest.mark.scenario("AUTH-00")
async def test_AUTH_00_no_auth_plugin_rejects_all(dut, creds, client_peer, details):
    """Build without an auth plugin: NEW from a client and from a node are both
    rejected, after (not instead of) the call-token check."""
    if creds.auth != "none":
        pytest.skip("set ASTERISM_DUT_AUTH=none when the DUT is built without an auth plugin")
    attempts = {
        "client": _opts(creds, username=creds.user or "conformance-client",
                        secret=creds.secret or "conformance-secret-000000"),
        "node": _opts(creds, username="radio", secret="conformance-secret-000000",
                      calling_number="654321", calling_name=None),
    }
    for label, opts in attempts.items():
        call, res = await client_peer.call(dut, opts, timeout=10)
        details[label] = {"outcome": res.outcome, "cause": res.cause, "authreq": res.authreq,
                          "frames": [f.name for f in call.rx_frames]}
        assert _calltoken_frames(call), f"{label}: no CALLTOKEN exchange before the decision"
        assert res.outcome != "accepted", f"{label}: DUT with no auth plugin ACCEPTed a call"
        assert res.outcome == "rejected", f"{label}: expected REJECT, got {res.outcome} ({res.detail})"


@pytest.mark.scenario("HAR-CALL-01")
async def test_HAR_CALL_01_basic_call_and_audio(dut, creds, client_peer, details, scenario_trace):
    """Client connects, sends a 1 kHz tone for 2 s, stays up 5 s without the DUT
    hanging up, PING and LAGRQ are answered, and HANGUP is acknowledged."""
    if creds.auth == "none":
        pytest.skip("ASTERISM_DUT_AUTH=none: the DUT accepts no calls")
    if not (creds.user and creds.secret):
        pytest.skip("ASTERISM_DUT_USER / ASTERISM_DUT_SECRET not set")
    call, res = await client_peer.call(dut, _opts(creds), timeout=10)
    details["connect"] = res.outcome
    assert res.outcome == "accepted", f"call not accepted: {res}"
    t0 = asyncio.get_running_loop().time()
    answered = await call.wait_answered(10)
    details["control"] = call.control_events
    assert answered, f"no ANSWER (control events: {call.control_events})"
    sent = await call.send_tone(1000, 2.0)
    details["voice_frames_sent"] = sent
    rtt = await call.ping()
    lag = await call.lagrq()
    details["rtt_ms"] = None if rtt is None else round(rtt * 1000, 2)
    details["lag_ms"] = lag
    assert rtt is not None, "PING not answered with PONG"
    assert lag is not None, "LAGRQ not answered with LAGRP"
    remaining = 5.0 - (asyncio.get_running_loop().time() - t0)
    if remaining > 0:
        await asyncio.sleep(remaining)
    assert not call.is_down, f"DUT ended the call early: {call.end_reason} cause={call.cause!r}"
    acked = await call.hangup()
    details["hangup_acked"] = acked
    details["rx_voice_frames"] = len(call.rx_audio)
    details["anomalies"] = call.anomalies
    details["stats"] = dict(call.stats)
    if call.rx_audio and scenario_trace.jsonl_path:
        details["recording"] = str(call.write_wav(scenario_trace.jsonl_path.with_suffix(".wav")))
    assert acked, "HANGUP not acknowledged"
