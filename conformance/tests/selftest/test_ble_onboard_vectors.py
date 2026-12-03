"""The Bluetooth onboarding validator (crates/asterism-ble-onboard) and
firmware/tools/provision.py must accept and refuse the same settings. Both
run the cases in crates/asterism-ble-onboard/tests/validation-vectors.txt;
this is provision.py's side."""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
PROVISION = ROOT / "firmware" / "tools" / "provision.py"
VECTORS = ROOT / "crates" / "asterism-ble-onboard" / "tests" / "validation-vectors.txt"
BASE = {"wifi_ssid": "example-network", "wifi_pass": "example-passphrase", "node_number": "123456"}


def load_cases():
    cases, name, values = [], None, None
    for line in VECTORS.read_text().splitlines():
        line = line.rstrip()
        if not line or line.startswith("#"):
            continue
        cmd, _, rest = line.partition(" ")
        if cmd == "case":
            name, values = rest, dict(BASE)
        elif cmd == "set":
            k, _, v = rest.partition(" ")
            values[k] = v
        elif cmd == "unset":
            values.pop(rest, None)
        elif cmd == "expect":
            cases.append(pytest.param(dict(values), rest, id=name))
        else:
            raise ValueError(f"bad line: {line}")
    return cases


@pytest.fixture(scope="module")
def provision():
    spec = importlib.util.spec_from_file_location("asterism_provision_vectors", PROVISION)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


@pytest.mark.parametrize("values, expect", load_cases())
def test_vector(provision, values, expect):
    errs = provision.validate(values)
    # provision checks client accounts (the old test_client_* keys among
    # them) apart from the other settings, when it collects them.
    errs += provision.client_problems(provision.clients_from(values, []))[0]
    if expect == "ok":
        assert errs == []
    else:
        assert errs, "expected a problem"
        assert errs[0].startswith(expect), errs
