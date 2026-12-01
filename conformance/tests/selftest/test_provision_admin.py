"""The web UI admin password in firmware/tools/provision.py: the same policy
and the same stored record as the firmware (asterism-plugin-webui,
`password::set_admin_password`), proved by a test vector both sides check,
and the NVS read-back that keeps a board's admin password when provision
rewrites the partition.

Only made-up values."""

from __future__ import annotations

import hashlib
import importlib.util
import tempfile
from pathlib import Path

import pytest

PROVISION = Path(__file__).resolve().parents[3] / "firmware" / "tools" / "provision.py"

# Also in crates/asterism-plugin-webui/src/password.rs (SHARED_VECTOR).
VECTOR = (
    "example-admin-pass-42",
    bytes(range(16)),
    "pbkdf2-sha256$20000$000102030405060708090a0b0c0d0e0f$1e98c01d6ccba00f41a37f8d7bd969feb2c8961f0bf43be174b9f51d3462886a",
)
BASE = {"wifi_ssid": "example-network", "wifi_pass": "example-passphrase", "node_number": "123456"}


@pytest.fixture(scope="module")
def provision():
    spec = importlib.util.spec_from_file_location("asterism_provision_admin", PROVISION)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


def verify(record: str, pw: str) -> bool:
    _, it, salt, h = record.split("$")
    return hashlib.pbkdf2_hmac("sha256", pw.encode(), bytes.fromhex(salt), int(it)).hex() == h


def test_record_matches_the_firmware(provision):
    pw, salt, record = VECTOR
    assert provision.admin_record(pw, salt) == record
    fresh = provision.admin_record(pw)
    assert fresh != record and verify(fresh, pw) and provision.is_admin_record(fresh)
    assert pw not in fresh


@pytest.mark.parametrize("pw,why", [
    ("short", "at least 8"),
    ("x" * 129, "at most 128"),
    ("two\nlines-here", "single line"),
    ("asterism", "default"),
])
def test_policy_refusals(provision, pw, why):
    problem = provision.admin_policy_problem(pw)
    assert problem and why in problem
    errs = provision.validate({**BASE, "web_admin_password": pw})
    assert any(why in e for e in errs)
    assert all(pw not in e for e in errs)


def test_policy_accepts(provision):
    for pw in ["example-admin-pass-42", "ä" * 8, "x" * 128]:
        assert provision.admin_policy_problem(pw) is None
    assert provision.validate({**BASE, "web_admin_password": "example-admin-pass-42"}) == []


def test_erased_flash_has_no_record(provision):
    assert provision.nvs_find_string(b"\xff" * 0x10000, "asterism", "webui_admin") is None


def _generator(provision):
    try:
        return provision.nvs_python()
    except provision.ProvisionError:
        pytest.skip("ESP-IDF's NVS partition generator is not installed")


def test_record_round_trips_through_an_nvs_image(provision):
    _generator(provision)
    pw = VECTOR[0]
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "a").mkdir()
        img = provision.build_image({**BASE, "web_admin_password": pw}, [], tmp / "a", 0x10000).read_bytes()
        assert pw.encode() not in img
        found = provision.nvs_find_string(img, "asterism", "webui_admin")
        assert found and verify(found, pw)
        assert provision.nvs_find_string(img, "asterism", "wifi_ssid") == "example-network"
        # Carried over when the secrets file does not set it.
        (tmp / "b").mkdir()
        img2 = provision.build_image(dict(BASE), [], tmp / "b", 0x10000, found).read_bytes()
        assert provision.nvs_find_string(img2, "asterism", "webui_admin") == found
        # Not set and not carried over: no record, so the default applies.
        (tmp / "c").mkdir()
        img3 = provision.build_image(dict(BASE), [], tmp / "c", 0x10000).read_bytes()
        assert provision.nvs_find_string(img3, "asterism", "webui_admin") is None


# Every optional key the merged features add, in one secrets file: the
# admin password (web UI), client accounts and inbound lists (access
# control), announcements and the web UI switch. All fake values.
COMBINED = """\
wifi_ssid = "example-network"
wifi_pass = "example-passphrase"
node_number = "123456"
link_allowlist = "654321"
inbound_allow = "654321"
inbound_deny = "111111"
announce = "false"
announce_mode = "all"
webui = "true"
web_admin_password = "example-admin-pass-42"

[[client]]
username = "example-phone"
secret = "example-secret-not-real-0123456789"
may_command = "true"

[[client]]
username = "example-hotspot"
secret = "example-secret-not-real-9876543210"
"""


def test_every_feature_key_in_one_image(provision, tmp_path):
    """The merged key table, validation and image building accept every
    feature's keys together, and the admin password is stored only as its
    record beside the client accounts."""
    _generator(provision)
    secrets = tmp_path / "secrets.toml"
    secrets.write_text(COMBINED)
    secrets.chmod(0o600)
    values, clients = provision.collect(secrets, allow_prompt=False)
    assert provision.validate(values) == []
    assert [c.username for c in clients] == ["example-phone", "example-hotspot"]
    for k in ("inbound_allow", "inbound_deny", "announce", "announce_mode", "webui", "web_admin_password"):
        assert k in values, k
    (tmp_path / "img").mkdir()
    img = provision.build_image(values, clients, tmp_path / "img", 0x10000).read_bytes()
    assert b"example-admin-pass-42" not in img
    record = provision.nvs_find_string(img, "asterism", "webui_admin")
    assert record and verify(record, "example-admin-pass-42")
    assert provision.nvs_find_string(img, "asterism", "announce_mode") == "all"
    assert provision.nvs_find_string(img, "asterism", "in_allow") == "654321"
    assert provision.nvs_find_string(img, "asterism", "cl0_user") == "example-phone"
    assert provision.nvs_find_string(img, "asterism", "cl1_user") == "example-hotspot"
    # Bad values from different features are all reported together, and no
    # message repeats the value.
    bad = dict(values, announce_mode="loud", webui="maybe", web_admin_password="short")
    errs = "; ".join(provision.validate(bad))
    for why in ("announce_mode", "webui", "web_admin_password"):
        assert why in errs, errs
    assert "short" not in errs
