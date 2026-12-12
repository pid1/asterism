"""BR-03: the bridge under load (#25).

Fills the bridge with client legs that all talk at once, for minutes, and
checks every leg keeps hearing the others without gaps. Runs against any
DUT (`ASTERISM_DUT` and a client account, as for CLI-01), and only when
asked, because it is long:

  ASTERISM_BR03=1             run it
  ASTERISM_BR03_LEGS          client legs to open (default 8; a board whose
                              speaker is a leg of its own, such as the Nanit
                              or MagTag, has room for 7)
  ASTERISM_BR03_SECONDS       how long every leg talks (default 600)

Scripted peers only: never use public nodes as load. Each leg sends its own
tone as 20 ms frames; the bridge sends each leg the mix of the others. Pass
criteria, per leg: it stays up to the end; it receives at least 99 % of the
frames expected for the time everyone talked; no gap in the received
timestamps longer than 100 ms; PING answered throughout; HANGUP
acknowledged. The DUT's own tick timing is read from its log separately
(see the platform page), since this scenario sees only the network side.
"""

from __future__ import annotations

import asyncio
import os

import pytest

from asterism_conformance.peer import CallOptions, ScriptedPeer

GAP_LIMIT_MS = 100
MIN_RECEIVED = 0.99


def _opts(creds) -> CallOptions:
    return CallOptions(called_number=creds.node, username=creds.user, secret=creds.secret)


@pytest.mark.scenario("BR-03")
async def test_BR_03_full_bridge_everyone_talking(dut, creds, details):
    if os.environ.get("ASTERISM_BR03") != "1":
        pytest.skip("long load test: set ASTERISM_BR03=1 to run it")
    if creds.auth == "none":
        pytest.skip("ASTERISM_DUT_AUTH=none: the DUT accepts no calls")
    if not (creds.user and creds.secret):
        pytest.skip("ASTERISM_DUT_USER / ASTERISM_DUT_SECRET not set")
    legs = int(os.environ.get("ASTERISM_BR03_LEGS", "8"))
    seconds = float(os.environ.get("ASTERISM_BR03_SECONDS", "600"))
    details.update(legs=legs, seconds=seconds)

    # A peer of its own, without the per-packet trace the other scenarios
    # keep: at 8 legs that is about 800 packets a second, and writing each
    # one would slow the harness enough to miss the DUT's deadlines.
    client_peer = ScriptedPeer(host=os.environ.get("ASTERISM_BIND", "0.0.0.0"), name="br03")
    await client_peer.start()
    try:
        await _run(dut, creds, client_peer, details, legs, seconds)
    finally:
        await client_peer.close()


async def _run(dut, creds, client_peer, details, legs: int, seconds: float) -> None:
    calls = []
    for i in range(legs):
        call, res = await client_peer.call(dut, _opts(creds), timeout=10)
        assert res.outcome == "accepted", f"leg {i + 1}: not accepted ({res.outcome}: {res.detail})"
        assert await call.wait_answered(10), f"leg {i + 1}: no ANSWER"
        calls.append(call)
        await asyncio.sleep(0.5)  # well inside the DUT's per-source rate limit
    details["connected"] = len(calls)

    # Everyone talks at once, each on its own tone.
    loop = asyncio.get_running_loop()
    rx_before = [len(c.rx_audio) for c in calls]
    t0 = loop.time()
    async def talk(c, freq: float) -> int:
        # In short pieces: making a long tone at once would hold up the
        # event loop for seconds, and the DUT would rightly drop calls whose
        # far end stopped answering.
        sent, left = 0, seconds
        while left > 0 and not c.is_down:
            piece = min(5.0, left)
            sent += await c.send_tone(freq, piece, amplitude=4000)
            left -= piece
        return sent

    talkers = [asyncio.create_task(talk(c, 400 + 100 * i)) for i, c in enumerate(calls)]

    async def watch() -> list[float | None]:
        rtts: list[float | None] = []
        while not all(t.done() for t in talkers):
            await asyncio.sleep(min(30.0, max(1.0, seconds / 10)))
            for c in calls:
                if not c.is_down:
                    rtts.append(await c.ping(timeout=3.0))
        return rtts

    rtts = await watch()
    sent = await asyncio.gather(*talkers)
    elapsed = loop.time() - t0
    details["talk_seconds"] = round(elapsed, 1)
    answered = [r for r in rtts if r is not None]
    details["pings"] = {"sent": len(rtts), "answered": len(answered),
                        "max_rtt_ms": round(max(answered) * 1000, 1) if answered else None}

    per_leg = []
    problems = []
    for i, (c, before, n_sent) in enumerate(zip(calls, rx_before, sent)):
        frames = c.rx_audio[before:]
        stamps = sorted({ts for ts, _ in frames})
        gaps = [b - a for a, b in zip(stamps, stamps[1:]) if b - a > 20]
        span_ms = (stamps[-1] - stamps[0] + 20) if stamps else 0
        received_share = len(stamps) * 20 / span_ms if span_ms else 0.0
        leg = {"sent": n_sent, "received": len(stamps), "span_s": round(span_ms / 1000, 1),
               "received_share": round(received_share, 4), "gaps_over_20ms": len(gaps),
               "max_gap_ms": max(gaps) if gaps else 0, "up": not c.is_down}
        per_leg.append(leg)
        if c.is_down:
            problems.append(f"leg {i + 1} went down: {c.end_reason} {c.cause!r}")
        if span_ms < seconds * 1000 * 0.95:
            problems.append(f"leg {i + 1} heard only {span_ms / 1000:.0f} s of {seconds:.0f} s")
        if received_share < MIN_RECEIVED:
            problems.append(f"leg {i + 1} received {received_share:.2%} of its frames")
        if gaps and max(gaps) > GAP_LIMIT_MS:
            problems.append(f"leg {i + 1} had a {max(gaps)} ms gap")
    details["per_leg"] = per_leg

    acked = [await c.hangup() for c in calls]
    details["hangups_acked"] = sum(bool(a) for a in acked)
    assert len(answered) == len(rtts), f"PINGs not answered: {len(rtts) - len(answered)} of {len(rtts)}"
    assert not problems, "; ".join(problems)
    assert all(acked), "a HANGUP was not acknowledged"
