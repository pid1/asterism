"""Checks shared by more than one scenario."""

from __future__ import annotations

from dataclasses import replace
from typing import Awaitable, Callable

from .iax2 import IE, AuthMethod, IaxSubclass
from .peer import CallOptions, ScriptedPeer


async def md5_client(peer: ScriptedPeer, target, opts: CallOptions, details: dict,
                     while_up: Callable[[], Awaitable[None]] | None = None) -> None:
    """CLI-01's pass criteria for one client account: with the right secret
    the DUT does the token exchange, challenges with MD5 and accepts (the
    call is answered and hung up cleanly; ``while_up`` runs meanwhile); with
    a wrong secret it REJECTs. Two NEWs, one failed login."""
    assert opts.secret, "md5_client needs a secret"
    call, res = await peer.call(target, opts, timeout=10)
    details["right_outcome"] = res.outcome
    assert res.token, "no CALLTOKEN exchange happened"
    assert res.authreq, "DUT accepted/handled the client without an MD5 challenge"
    methods = [f.ies.get_int(IE.AUTHMETHODS) for f in call.rx_frames if f.is_iax(IaxSubclass.AUTHREQ)]
    details["authmethods"] = methods
    assert methods and methods[0] & AuthMethod.MD5, f"AUTHREQ did not offer MD5: {methods}"
    assert res.outcome == "accepted", f"right secret not accepted: {res}"
    await call.wait_answered(5)
    if while_up is not None:
        await while_up()
    assert await call.hangup(), "HANGUP not acknowledged"

    bad, res_bad = await peer.call(target, replace(opts, secret=opts.secret + "-wrong"), timeout=10)
    details["wrong_outcome"] = res_bad.outcome
    details["wrong_cause"] = res_bad.cause
    assert res_bad.outcome == "rejected", f"wrong secret must be REJECTed, got {res_bad}"
