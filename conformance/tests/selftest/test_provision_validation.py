"""Validation in firmware/tools/provision.py for the settings whose syntax
the firmware also checks (`nodes`, `dns_domain`, `allow_same_nat`, `startup_link`). The
firmware's own parser is unit-tested in asterism-core
(`lookup::parse_node_table`) and asterism-plugin-lookup-asl-dns
(`valid_domain`); these cases mirror those tests so the two agree.

Only made-up values: example node numbers and documentation addresses."""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

PROVISION = Path(__file__).resolve().parents[3] / "firmware" / "tools" / "provision.py"


@pytest.fixture(scope="module")
def provision():
    spec = importlib.util.spec_from_file_location("asterism_provision", PROVISION)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


BASE = {"wifi_ssid": "example-network", "wifi_pass": "example-passphrase", "node_number": "123456"}


@pytest.mark.parametrize("value", [
    "",
    "1998=192.0.2.10:4570",
    "1998=192.0.2.10:4570, 1999=192.0.2.11",
    "1998=192.0.2.10 1999=192.0.2.11:4569",
    "1998=[2001:db8::1]:4569",
    "1998=2001:db8::1",
    ",".join(f"{n}=192.0.2.{n}" for n in range(1, 17)),
])
def test_node_table_accepted(provision, value):
    assert provision.node_table_problem(value) is None
    assert provision.validate({**BASE, "nodes": value}) == []


@pytest.mark.parametrize("value, problem", [
    ("1998", "entry 1 is not node=address"),
    ("1998=192.0.2.1,19x9=192.0.2.2", "entry 2: not a node number"),
    ("1998=node.example.org:4569", "entry 1: not an IP"),
    ("1998=192.0.2.1:0", "entry 1: not an IP"),
    ("1998=192.0.2.1:70000", "entry 1: not an IP"),
    ("1998=[192.0.2.1]:4569", "entry 1: not an IP"),
    ("1998=192.0.2.1,1998=192.0.2.2", "entry 2: node listed twice"),
    (",".join(f"{n}=192.0.2.{n}" for n in range(1, 18)), "more than 16 entries"),
])
def test_node_table_refused(provision, value, problem):
    got = provision.node_table_problem(value)
    assert got is not None and problem in got
    # Problems name positions, never addresses.
    assert "192.0.2" not in got and "example.org" not in got
    assert any(problem in e for e in provision.validate({**BASE, "nodes": value}))


@pytest.mark.parametrize("domain, ok", [
    ("nodes.allstarlink.org", True),
    ("nodes.example.org.", True),
    ("a-b.example", True),
    ("localhost", False),
    ("", False),
    ("nodes..example.org", False),
    ("-nodes.example.org", False),
    ("nodes-.example.org", False),
    ("nodes example.org", False),
    ("a" * 64 + ".org", False),
])
def test_dns_domain(provision, domain, ok):
    assert provision.valid_domain(domain) is ok
    errs = provision.validate({**BASE, "dns_domain": domain})
    assert (errs == []) is ok


def test_allow_same_nat_is_a_bool(provision):
    assert provision.validate({**BASE, "allow_same_nat": "false"}) == []
    assert provision.validate({**BASE, "allow_same_nat": "true"}) == []
    assert provision.validate({**BASE, "allow_same_nat": "maybe"}) == ["allow_same_nat must be true or false"]
    assert provision.KEYS["allow_same_nat"][:2] == ("same_nat", "u8")
    # NVS keys are at most 15 characters.
    assert all(len(nvs) <= 15 for nvs, _t, _s in provision.KEYS.values())


# -- hardened or not: provision asks the board before encrypting -------------

class _Done:
    def __init__(self, out: str, code: int = 0):
        self.stdout, self.returncode = out, code


@pytest.mark.parametrize("out,code,want", [
    ("Secure Boot: Disabled\nFlash Encryption: Disabled\n", 0, False),
    ("Secure Boot: Disabled\nFlash Encryption: Enabled\n", 0, True),
    ("A fatal error occurred: could not connect\n", 2, None),
    ("no such line\n", 0, None),
])
def test_board_flash_encrypted_reads_get_security_info(provision, monkeypatch, out, code, want):
    seen = []
    monkeypatch.setattr(provision, "esptool_cmd", lambda: ["esptool"])
    monkeypatch.setattr(provision.subprocess, "run", lambda cmd, **kw: (seen.append(cmd), _Done(out, code))[1])

    class NoLock:
        def __init__(self, *a, **k): pass
        def __enter__(self): return self
        def __exit__(self, *a): return False
    monkeypatch.setattr(provision, "PortLock", NoLock)
    if want is None:
        with pytest.raises(provision.ProvisionError, match="--nvs-key|--plain-nvs"):
            provision.board_flash_encrypted("/dev/example")
    else:
        assert provision.board_flash_encrypted("/dev/example") is want
    assert seen and seen[0][-1] == "get-security-info" and "--port" in seen[0]


@pytest.mark.parametrize("encrypted", [False, True])
def test_esptool_forces_only_an_nvs_encrypted_image(provision, monkeypatch, tmp_path, encrypted):
    # esptool refuses a plaintext write to a board with flash encryption and
    # Secure Download Mode on unless forced; the NVS partition is plaintext
    # by design and only an image encrypted with the NVS keys may be forced.
    seen = []
    monkeypatch.setattr(provision, "esptool_cmd", lambda: ["esptool"])
    monkeypatch.setattr(provision.subprocess, "run", lambda cmd, **kw: (seen.append(cmd), _Done(""))[1])

    class NoLock:
        def __init__(self, *a, **k): pass
        def __enter__(self): return self
        def __exit__(self, *a): return False
    monkeypatch.setattr(provision, "PortLock", NoLock)
    provision.flash_image(tmp_path / "nvs.bin", 0x9000, "/dev/example", "esptool",
                          no_stub=encrypted, nvs_encrypted=encrypted)
    cmd = seen[0]
    assert cmd[cmd.index("write-flash") + 1:][-2:] == ["0x9000", str(tmp_path / "nvs.bin")]
    assert ("--force" in cmd) is encrypted
    provision.flash_image(tmp_path / "nvs.bin", 0x9000, "/dev/example", "espflash", nvs_encrypted=encrypted)
    assert "--force" not in seen[1]


@pytest.mark.parametrize("values, problem", [
    ({"startup_link": "654321"}, None),
    ({"startup_link": "654321", "startup_link_mode": "transceive"}, None),
    ({"startup_link": "654321", "link_allowlist": "1999, 654321"}, None),
    ({"startup_link": "654321,1999"}, "one node number"),
    ({"startup_link": ""}, "one node number"),
    ({"startup_link": "123456"}, "own number"),
    ({"startup_link": "654321", "link_allowlist": "1999"}, "not in link_allowlist"),
    ({"startup_link": "654321", "startup_link_mode": "both"}, "monitor or transceive"),
    ({"startup_link_mode": "monitor"}, None),
])
def test_startup_link(provision, values, problem):
    """The rules of asterism-device-config's `StartupLink::check`."""
    errs = provision.validate({**BASE, **values})
    if problem is None:
        assert errs == []
    else:
        assert any(problem in e for e in errs), errs


# The same cases as asterism-plugin-statpost's `urls_are_checked`.
@pytest.mark.parametrize("url, ok", [
    ("http://stats.allstarlink.org/uhandler", True),
    ("HTTPS://example.org", True),
    ("http://[2001:db8::1]:8080/x", True),
    ("http://10.0.2.2:4680/uhandler", True),
    ("ftp://example.org/", False),
    ("example.org/uhandler", False),
    ("http:///uhandler", False),
    ("http://:80/", False),
    ("http://user:pw@example.org/", False),
    ("http://example.org/u?x=1", False),
    ("http://example.org/u#x", False),
    ("http://example.org/a b", False),
    ("http://example.org/é", False),
    ("http://example.org:0/", False),
    ("http://example.org:65536/", False),
    ("http://example.org:+80/", False),
    ("http://[::1]x/", False),
    ("http://example.org/" + "a" * 200, False),
])
def test_statpost_url(provision, url, ok):
    assert provision.valid_statpost_url(url) is ok
    errs = provision.validate({**BASE, "statpost_url": url})
    assert (errs == []) is ok
    assert all(url not in e for e in errs), "problems name the key, never the value"


@pytest.mark.parametrize("value, ok", [("30", True), ("60", True), ("600", True), ("29", False),
                                       ("601", False), ("", False), ("sixty", False), ("-60", False)])
def test_statpost_interval(provision, value, ok):
    assert (provision.validate({**BASE, "statpost_interval": value}) == []) is ok


def test_statpost_is_a_bool_and_off_by_default(provision):
    assert provision.KEYS["statpost"] == ("statpost", "u8", False)
    assert provision.validate({**BASE, "statpost": "true"}) == []
    assert provision.validate({**BASE, "statpost": "maybe"}) == ["statpost must be true or false"]


MESH = {"mesh": "true", "mesh_channel": "#test", "tts_key": "sk_00000000example0000"}
CLUB = {"mesh_channel": "club", "mesh_key": "izOH6cXN6mrJ5e26oRXNcg=="}


# The same rules as asterism-device-config's mesh.rs.
@pytest.mark.parametrize(("change", "setting"), [
    ({}, None),
    ({"mesh_channel": "public"}, None),
    (CLUB, None),
    ({**CLUB, "mesh_key": "8b3387e9c5cdea6ac9e5edbaa115cd72"}, None),
    ({"mesh_radio": "869.618, 62.5, 8, 8"}, None),
    ({"mesh": "false", "mesh_channel": "", "tts_key": ""}, None),
    ({"mesh_channel": ""}, "mesh_channel"),
    ({"mesh_channel": "#"}, "mesh_channel"),
    ({"mesh_channel": "x" * 32}, "mesh_channel"),
    ({"mesh_channel": "club"}, "mesh_key"),
    ({**CLUB, "mesh_key": "0" * 32}, "mesh_key"),
    ({**CLUB, "mesh_key": "8b33"}, "mesh_key"),
    ({"mesh_key": CLUB["mesh_key"]}, "mesh_key"),
    ({"mesh_radio": "910.525"}, "mesh_radio"),
    ({"mesh_radio": "433,62.5,7,5"}, "mesh_radio"),
    ({"mesh_radio": "910.525,100,7,5"}, "mesh_radio"),
    ({"tts_key": ""}, "tts_key"),
    ({"mesh_network": "meshtastic", "mesh_channel": "Public"}, None),
    ({"mesh_network": "meshtastic", "mesh_channel": "LongFast", "mesh_key": "AQ=="}, None),
    ({**CLUB, "mesh_network": "meshtastic"}, None),
    ({**CLUB, "mesh_key": "AQ=="}, "mesh_key"),
    ({"mesh_network": "meshtastic"}, "mesh_key"),
    ({"mesh_network": "meshtastic", "mesh_channel": "a name too long"}, "mesh_channel"),
    ({"mesh_network": "meshtastic", "mesh_channel": "Public", "mesh_radio": "906.875,125,9,5"}, "mesh_channel"),
    ({"mesh_network": "lorawan"}, "mesh_network"),
    ({"tts_voice": "../x"}, "tts_voice"),
])
def test_mesh(provision, change, setting):
    errs = provision.validate({**BASE, **MESH, **change})
    if setting is None:
        assert errs == []
    else:
        assert len(errs) == 1 and errs[0].startswith(setting), errs
        assert change.get("mesh_key", "x" * 40) not in errs[0]


def test_mesh_is_off_by_default_and_its_keys_are_secrets(provision):
    assert provision.KEYS["mesh_key"][2] and provision.KEYS["tts_key"][2]
    assert "mesh" in provision.BOOL_KEYS
