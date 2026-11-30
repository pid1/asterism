"""Constants and helpers shared by self-tests."""

from __future__ import annotations

from asterism_conformance.peer import CallOptions, Timing

DEMO_USER = "demo-user"
DEMO_SECRET = "demo-secret-0123456789abcdef"  # made up, >= 24 chars as recommended for secrets
NODE = "123456"

FAST = Timing(initial_rto=0.1, min_rto=0.05, max_retries=4)


def client_opts(**kw) -> CallOptions:
    base = dict(called_number=NODE, username=DEMO_USER, secret=DEMO_SECRET,
                calling_number="5550100", calling_name="Conformance Client")
    base.update(kw)
    return CallOptions(**base)
