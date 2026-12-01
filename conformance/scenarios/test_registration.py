"""Registration scenarios (REG-01, REG-02) against a managed asterism-host and
a local mock of the registration service (asterism_conformance/regmock.py).

The host registers only with the mock: `[registration_mock]` accepts nothing
but plain HTTP to a loopback address, with `insecure_plain_http = true`. The
real registration service is never contacted. The node is the example node
123456 and the password is obviously fake; the scenarios check that it does
not appear in the host's log, its control output, its pcap, the mock's
records or the report.

All of them skip when ASTERISM_HOST_BIN is unset (see conftest.py).
"""

from __future__ import annotations

import asyncio
import json
import os
import re
from dataclasses import dataclass

import pytest

from asterism_conformance.dut import LINK_CLIENT
from asterism_conformance.peer import CallOptions
from asterism_conformance.regmock import RegistrationMock

pytestmark = pytest.mark.asyncio

NODE = "123456"
FAKE_PASSWORD = "fake-node-password-for-conformance-only"
#: Shortened retry timing for the failure-mode scenarios (the board's is
#: 5 s doubling to 300 s; REG-02's first scenario checks those).
FAST = {"timeout_ms": 1000, "backoff_initial_ms": 250, "backoff_max_ms": 1000}

ATTEMPT = re.compile(
    r"registration: attempt (\d+) started at (\d+) ms, took (\d+) ms: "
    r"(registered|failed)(?: \((.*?)\); \d+ failure)?.*?(?:next|retry) in (\d+) ms"
)


@dataclass
class Attempt:
    n: int
    start_ms: int
    took_ms: int
    ok: bool
    reason: str
    next_ms: int


def attempts(dut) -> list[Attempt]:
    out = []
    for line in dut.log_path.read_text().splitlines():
        m = ATTEMPT.search(line)
        if m:
            out.append(Attempt(int(m[1]), int(m[2]), int(m[3]), m[4] == "registered", m[5] or "", int(m[6])))
    return out


async def wait_attempts(dut, pred, timeout: float) -> list[Attempt]:
    loop = asyncio.get_running_loop()
    deadline = loop.time() + timeout
    while True:
        a = attempts(dut)
        if pred(a) or loop.time() > deadline:
            return a
        await asyncio.sleep(0.1)


def dut_port() -> int:
    return int(os.environ.get("ASTERISM_DUT_PORT", "4570"))


def start_mock(**kw) -> RegistrationMock:
    kw.setdefault("password", FAKE_PASSWORD)
    kw.setdefault("node", NODE)
    kw.setdefault("port", dut_port())
    return RegistrationMock(**kw).start()


def reg_dut(make_dut, mock: RegistrationMock, **extra):
    return make_dut(node=NODE, port=dut_port(),
                    registration_mock={"url": mock.url, "password": FAKE_PASSWORD, **extra})


def assert_no_password(dut, mock: RegistrationMock, details: dict) -> None:
    """The fake password appears nowhere the harness keeps or uploads."""
    pw = FAKE_PASSWORD.encode()
    for path in (dut.log_path, dut.pcap_path):
        if path.exists():
            assert pw not in path.read_bytes(), f"node password found in {path.name}"
    assert FAKE_PASSWORD not in "\n".join(dut.lines), "node password in the host's control output"
    assert FAKE_PASSWORD not in json.dumps(mock.records()), "node password in the mock's records"
    assert FAKE_PASSWORD not in json.dumps(details, default=str), "node password in the report details"
    assert not str(dut.config_path).startswith(str(dut.log_path.parent)), "config with a password in the reports"


def mock_summary(mock: RegistrationMock) -> list[dict]:
    t0 = mock.requests[0].t if mock.requests else 0.0
    return [{"t_s": round(r["t"] - t0, 3), "mode": r["mode"], "status": r["status"], "problems": r["problems"],
             "passwd_matches": r["passwd_matches"], "body": r["body"]} for r in mock.records()]


def check_backoff(fails: list[Attempt], initial: int, cap: int, tolerance_ms: int = 250) -> list[int]:
    """The retry delays double from ``initial`` to ``cap`` and the host keeps
    to them. Returns the observed gaps between attempt starts."""
    delays = [a.next_ms for a in fails]
    want = initial
    for d in delays:
        assert d == want, f"retry delays {delays}: want doubling from {initial} ms to {cap} ms"
        want = min(want * 2, cap)
    gaps = [b.start_ms - a.start_ms for a, b in zip(fails, fails[1:])]
    for a, gap in zip(fails, gaps):
        assert abs(gap - (a.took_ms + a.next_ms)) <= tolerance_ms, \
            f"attempt {a.n}: next one {gap} ms later, scheduled {a.took_ms + a.next_ms} ms"
    return gaps


# ---------------------------------------------------------------------------
# REG-01
# ---------------------------------------------------------------------------


@pytest.mark.scenario("REG-01")
async def test_REG_01_registers_and_honours_refresh(make_dut, details):
    """The request matches the registration contract (POST, JSON, port and
    the node with its password and remote 0), the reply is accepted, and the
    next registration comes when the reply's `refresh` says: 16 s, then a
    `refresh` of 2 s is raised to the 15 s minimum."""
    mock = start_mock(refresh_sequence=[16, 2], refresh=16)
    try:
        dut = reg_dut(make_dut, mock)
        log = dut.log_path.read_text()
        assert "WARNING: registering node 123456 with a MOCK registration service" in log
        loop = asyncio.get_running_loop()
        deadline = loop.time() + 40
        while len(mock.requests) < 3 and loop.time() < deadline:
            await asyncio.sleep(0.2)
        await asyncio.sleep(0.3)
        recs = mock.records()
        times = mock.times()
        gaps = [round(b - a, 2) for a, b in zip(times, times[1:])]
        tries = attempts(dut)
        status = await dut.status()
        details.update(requests=mock_summary(mock), gaps_s=gaps,
                       host_next_ms=[a.next_ms for a in tries], registration=status.get("registration"))
        assert len(recs) >= 3, f"expected 3 registrations in 40 s, got {len(recs)}"
        for r in recs:
            assert r["problems"] == [], f"request does not match the contract: {r['problems']}"
            assert r["passwd_matches"] is True, "wrong node password in the request"
            assert r["method"] == "POST"
        body = recs[0]["body"]
        assert body["port"] == dut_port()
        assert body["data"]["nodes"][NODE] == {"node": NODE, "passwd": "<redacted>", "remote": 0}
        assert all(a.ok for a in tries[:3]), f"host did not accept the reply: {tries[:3]}"
        assert [a.next_ms for a in tries[:2]] == [16_000, 15_000]
        assert abs(gaps[0] - 16) <= 1.0, f"refresh 16 s not honoured: next after {gaps[0]} s"
        assert abs(gaps[1] - 15) <= 1.0, f"refresh 2 s not raised to 15 s: next after {gaps[1]} s"
        assert status["registration"]["state"] == "registered"
        # Positive control for the leak checks: the string searched for is
        # the password the host was given.
        assert FAKE_PASSWORD in dut.config_path.read_text()
        dut.stop()
        assert not dut.config_path.exists(), "the config with the password was not removed"
        assert_no_password(dut, mock, details)
    finally:
        mock.close()


# ---------------------------------------------------------------------------
# REG-02
# ---------------------------------------------------------------------------


@pytest.mark.scenario("REG-02")
async def test_REG_02_default_backoff(make_dut, details):
    """With the board's timing: after a 5xx the host retries 5 s later, then
    10 s later (doubling towards the 300 s cap, which the plugin's unit tests
    check)."""
    mock = start_mock(mode="http_5xx")
    try:
        dut = reg_dut(make_dut, mock)
        tries = await wait_attempts(dut, lambda a: len(a) >= 3, 20)
        times = mock.times()
        details.update(requests=mock_summary(mock), host=[a.__dict__ for a in tries],
                       gaps_s=[round(b - a, 2) for a, b in zip(times, times[1:])])
        assert len(tries) >= 3 and not any(a.ok for a in tries)
        assert all("HTTP status 503" in a.reason for a in tries)
        check_backoff(tries[:3], 5_000, 300_000)
        assert len(times) >= 3
        assert abs((times[1] - times[0]) - 5) <= 0.5 and abs((times[2] - times[1]) - 10) <= 0.5
        assert_no_password(dut, mock, details)
    finally:
        mock.close()


REASONS = {
    "down": "transport: connect",
    "timeout": "timed out",
    "http_5xx": "HTTP status 503",
    "malformed": "reply is not JSON",
    "no_address": "reply has no ipaddr",
}


@pytest.mark.scenario("REG-02")
@pytest.mark.parametrize("mode", list(REASONS))
async def test_REG_02_failure_backs_off_and_call_stays_up(mode, make_dut, make_peer, details):
    """Server down, a reply that never comes, 503, a non-JSON reply and JSON
    without `ipaddr`: each is a failed registration, retried after a delay
    that doubles up to the cap (shortened timing here: 250 ms to 1 s, 1 s
    deadline). A client call set up meanwhile stays up and answers PINGs
    throughout; when the mock recovers the host registers again and the
    backoff resets."""
    mock = start_mock(mode=mode, hold_s=3.0, refresh=16)
    try:
        dut = reg_dut(make_dut, mock, **FAST)
        peer = await make_peer()
        opts = CallOptions(called_number=NODE, username=LINK_CLIENT[0], secret=LINK_CLIENT[1],
                           calling_number="0", calling_name="REG02")
        call, res = await peer.call(dut.addr, opts, timeout=10)
        assert res.outcome == "accepted", f"client not accepted: {res}"
        assert await call.wait_answered(5)
        up_at = len(attempts(dut))

        pings: list[float | None] = []
        stop = asyncio.Event()

        async def keep_pinging():
            while not stop.is_set():
                pings.append(await call.ping(timeout=2.0))
                await asyncio.sleep(0.4)

        pinger = asyncio.create_task(keep_pinging())
        tries = await wait_attempts(dut, lambda a: len(a) >= up_at + 5 and len(a) >= 7, 30)
        mock.set_mode("ok")
        recovered = await wait_attempts(dut, lambda a: a and a[-1].ok, 5)
        stop.set()
        await pinger
        status = await dut.status()
        fails = [a for a in tries if not a.ok]
        details.update(mode=mode, host=[a.__dict__ for a in recovered], requests=mock_summary(mock),
                       pings=len(pings), pings_lost=sum(p is None for p in pings),
                       registration=status.get("registration"))

        assert len(fails) >= 7, f"only {len(fails)} failed attempts"
        for a in fails:
            assert REASONS[mode] in a.reason, f"attempt {a.n}: {a.reason!r}"
        gaps = check_backoff(fails, FAST["backoff_initial_ms"], FAST["backoff_max_ms"])
        details["gaps_ms"] = gaps
        assert gaps[0] < gaps[1] < gaps[2], f"retry spacing does not grow: {gaps}"
        cap = FAST["backoff_max_ms"] + max(a.took_ms for a in fails) + 250
        assert max(gaps) <= cap, f"retry spacing not bounded: {gaps}"
        assert sum(a.next_ms == FAST["backoff_max_ms"] for a in fails) >= 3, "never reached the cap"
        if mode == "timeout":
            assert all(abs(a.took_ms - FAST["timeout_ms"]) <= 300 for a in fails), "deadline not kept"
        if mode != "down":
            seen = mock.times(mode)
            mgaps = [b - a for a, b in zip(seen, seen[1:])]
            assert len(seen) >= len(fails) - 1 and mgaps[0] < mgaps[1] < mgaps[2], \
                f"the mock saw retries {mgaps}"

        last = recovered[-1]
        assert last.ok and last.next_ms == 16_000, f"no recovery or backoff not reset: {last}"
        assert status["registration"]["state"] == "registered"
        assert all(r["problems"] == [] for r in mock.records())

        # The call survived all of it.
        assert pings and all(p is not None for p in pings), f"{sum(p is None for p in pings)} PINGs unanswered"
        assert call.state == "up", f"call is {call.state}"
        assert any(leg["kind"] == "client" for leg in status["legs"]), f"client leg gone: {status}"
        assert "leg down" not in dut.log_path.read_text()
        assert await call.hangup()
        assert_no_password(dut, mock, details)
    finally:
        mock.close()
