"""Client-account scenarios against a managed asterism-host DUT (node 1997):
several MD5 client accounts, each with its own secret and command right,
and revoking one. No ASL3 VM needed; they skip when ASTERISM_HOST_BIN is
unset. The accounts are made up and valid only for the throwaway DUT.
"""

from __future__ import annotations

import asyncio
from dataclasses import replace

import pytest

from asterism_conformance.checks import md5_client
from asterism_conformance.dut import DUT_NODE
from asterism_conformance.peer import CallOptions

pytestmark = pytest.mark.asyncio

# (username, secret, may_command). Made-up, valid only for this DUT.
ACCOUNTS = [
    ("conformance-phone", "conformance-only-secret-not-real-0101", True),
    ("conformance-hotspot", "conformance-only-secret-not-real-0102", False),
    ("conformance-laptop", "conformance-only-secret-not-real-0103", False),
]
# The core allows 5 NEWs per address per 10 s (1 more every 2 s) and 5
# failed logins per minute; every check here stays under both.
PACE_S = 2.1


def _opts(user: str, secret: str) -> CallOptions:
    return CallOptions(called_number=DUT_NODE, username=user, secret=secret,
                       calling_number="0", calling_name="CONFCLI")


@pytest.mark.scenario("CLI-03")
async def test_CLI_03_several_clients_and_revocation(make_dut, make_peer, details):
    """CLI-01 passes for each of three client accounts (right secret
    accepted after an MD5 challenge, wrong secret REJECTed), each leg gets
    its own account's command right, and a username with no account is
    REJECTed. Then the DUT restarts with one account removed: that client is
    REJECTed with its old, right secret, and the other two still connect."""
    peer = await make_peer()
    dut = make_dut(auth=["iaxclient"], clients=ACCOUNTS)
    per_client: dict = {}
    for i, (user, secret, may) in enumerate(ACCOUNTS):
        if i:
            await asyncio.sleep(2 * PACE_S)
        d: dict = {}

        async def leg_command_right(user=user, may=may, d=d):
            st = await dut.status()
            legs = [l for l in st["legs"] if l["kind"] == "client"]
            d["may_command"] = [l["may_command"] for l in legs]
            assert [l["may_command"] for l in legs] == [may], f"{user}: legs {legs}"

        await md5_client(peer, dut.addr, _opts(user, secret), d, while_up=leg_command_right)
        per_client[user] = d
    details["clients"] = per_client

    await asyncio.sleep(PACE_S)
    _, res = await peer.call(dut.addr, _opts("conformance-nobody", ACCOUNTS[0][1]), timeout=10)
    details["unknown_user"] = {"outcome": res.outcome, "authreq": res.authreq}
    assert res.authreq, "an unknown username is challenged like any other"
    assert res.outcome == "rejected", f"unknown username: {res}"

    # Revoke the second account: restart with the other two only.
    revoked = ACCOUNTS[1]
    dut.stop()
    dut2 = make_dut(auth=["iaxclient"], clients=[a for a in ACCOUNTS if a is not revoked])
    _, res = await peer.call(dut2.addr, _opts(revoked[0], revoked[1]), timeout=10)
    details["revoked"] = {"outcome": res.outcome, "authreq": res.authreq, "cause": res.cause}
    assert res.authreq, "a revoked client is challenged like an unknown username"
    assert res.outcome == "rejected", f"revoked client with its old secret: {res}"
    kept: dict = {}
    for user, secret, _may in ACCOUNTS:
        if (user, secret, _may) == revoked:
            continue
        await asyncio.sleep(PACE_S)
        call, res = await peer.call(dut2.addr, _opts(user, secret), timeout=10)
        kept[user] = res.outcome
        assert res.outcome == "accepted", f"{user} after revoking {revoked[0]}: {res}"
        await call.wait_answered(5)
        assert await call.hangup()
    details["kept_after_revocation"] = kept


@pytest.mark.scenario("AUTH-01")
async def test_AUTH_01_failed_logins_from_one_address_are_limited(make_dut, make_peer, details):
    """Five wrong secrets from one address within a minute block it: the
    next attempt, even with the right secret, gets no reply at all (not even
    a CALLTOKEN). A client at another address is not affected (checked in
    the core's unit tests; the harness has one address here)."""
    user, secret, _ = ACCOUNTS[0]
    peer = await make_peer()
    dut = make_dut(auth=["iaxclient"], clients=ACCOUNTS)
    outcomes = []
    for i in range(5):
        if i:
            await asyncio.sleep(PACE_S)
        _, res = await peer.call(dut.addr, replace(_opts(user, secret), secret=f"{secret}-wrong{i}"), timeout=10)
        outcomes.append(res.outcome)
    details["wrong"] = outcomes
    assert outcomes == ["rejected"] * 5, outcomes
    await asyncio.sleep(PACE_S)
    call, res = await peer.call(dut.addr, _opts(user, secret), timeout=4)
    details["after"] = {"outcome": res.outcome, "frames": [f.name for f in call.rx_frames]}
    assert res.outcome == "timeout" and not call.rx_frames, f"blocked address got a reply: {res}"
