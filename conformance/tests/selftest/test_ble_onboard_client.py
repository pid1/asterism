"""The Bluetooth onboarding reference client (firmware/tools/ble_onboard.py)
against the fake peripheral (crates/asterism-ble-onboard's
`fake-peripheral` example: the firmware's own state machine and
encodings behind a pipe). No radio is involved: this checks the client's
encodings and flow, not Bluetooth.

Made-up values only."""

from __future__ import annotations

import asyncio
import hashlib
import importlib.util
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
CLIENT = ROOT / "firmware" / "tools" / "ble_onboard.py"
PASS = "example-passphrase-not-real"
ADMIN = "example-admin-password-not-real"


@pytest.fixture(scope="module")
def client():
    spec = importlib.util.spec_from_file_location("asterism_ble_onboard_client", CLIENT)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def fake():
    if shutil.which("cargo") is None:
        pytest.skip("cargo not available to build the fake peripheral")
    subprocess.run(
        ["cargo", "build", "-q", "-p", "asterism-ble-onboard", "--example", "fake-peripheral"],
        cwd=ROOT,
        check=True,
    )
    return str(ROOT / "target" / "debug" / "examples" / "fake-peripheral")


def no_prompt(_prompt=""):
    raise AssertionError("must not prompt when the file has everything")


def write_secrets(path: Path, **extra: str) -> Path:
    values = {"wifi_ssid": "example-network", "wifi_pass": PASS, "node_number": "123456",
              "node_password": "example-node-password", **extra}
    path.write_text("".join(f'{k} = "{v}"\n' for k, v in values.items()))
    return path


def test_encodings(client):
    assert client.SERVICE == "49370001-a708-4ebb-a954-3b93f46381c4"
    assert client.tlv(bytes([0x10, 1, 1, 0x7E, 2, 9, 9, 0x15, 2, 44])) == [(0x10, b"\x01"), (0x7E, b"\x09\x09")]
    long = ",".join(f"{n}=192.0.2.{n}:4569" for n in range(1, 17))
    writes = client.setting_writes("nodes", long)
    assert len(writes) > 1
    assert writes[0][:2] == bytes([0x11, 0]) and all(w[:2] == bytes([0x11, 1]) for w in writes[1:])
    assert b"".join(w[2:] for w in writes) == long.encode()
    assert client.setting_writes("wifi_pass", "") == [bytes([0x02, 0])]
    st = client.decode_status(bytes([0x10, 1, 1, 0x20, 1, 3, 0x21, 2, 201, 0]))
    assert st["wifi"] == "failed" and st["wifi_reason"].startswith("201: no access point")
    assert client.describe_att_error(0x80 + 16).startswith("not allowed")


def run_setup(client, fake_cmd: str, secrets: Path, button: bool = False):
    t = client.FakeTransport(fake_cmd + (" --button" if button else ""))
    try:
        values = client.collect_settings(secrets, provisioned=False, ask=no_prompt, ask_plain=no_prompt)
        return asyncio.run(client.setup(t, None, values, t.press, reconnect_wait=0)), t
    except BaseException:
        t.close()
        raise


@pytest.mark.parametrize("button", [False, True], ids=["passkey board", "button board"])
def test_setup_end_to_end(client, fake, tmp_path, capsys, button):
    secrets = write_secrets(tmp_path / "settings.toml", callsign="N0CALL", iax_port="4570",
                            web_admin_password=ADMIN)
    result, t = run_setup(client, fake, secrets, button)
    try:
        assert result["wifi"] == "connected"
        assert result["address"] == "192.0.2.10"
        assert result["registration"] == "registered"
        assert result["public_address"] == "198.51.100.7"
        assert result["public_port"] == 4569
        raw = asyncio.run(t.read(client.STATUS)) + asyncio.run(t.read(client.INFO))
        for secret in (PASS, "example-node-password", ADMIN):
            assert secret.encode() not in raw
        assert "wifi_pass" in result["configured"] and "callsign" in result["configured"]
        stored = t._cmd("stored").split(",")
        assert {"wifi_ssid", "wifi_pass", "node_number", "node_password", "callsign", "iax_port"} <= set(stored)
        # The admin password is stored only as the web UI's salted record
        # (the fake's salt is fixed at 07 07 ...; the board's is random).
        assert "webui_admin" in stored
        record = t._cmd("admin_record").removeprefix("ok ")
        salt = bytes([7] * 16)
        want = hashlib.pbkdf2_hmac("sha256", ADMIN.encode(), salt, 20_000).hex()
        assert record == f"pbkdf2-sha256$20000${salt.hex()}${want}"
        assert ADMIN not in record
        # Too short for the web UI's policy: refused on apply, nothing stored.
        asyncio.run(t.write(client.SETTING, client.setting_writes("web_admin_password", "short")[0]))
        with pytest.raises(client.AttError) as e:
            asyncio.run(t.write(client.CONTROL, bytes([client.CMD_APPLY])))
        assert e.value.code == 0x80 + 3
        assert t._cmd("admin_record").removeprefix("ok ") == record
    finally:
        t.close()
    out = capsys.readouterr()
    for secret in (PASS, "example-node-password", ADMIN):
        assert secret not in out.out + out.err
    # The board takes the admin password now (the web UI's hashed store).
    assert "skipping web_admin_password" not in out.out
    if button:
        assert "Press the button" in out.out


def test_invalid_passphrase_is_refused_and_nothing_stored(client, fake, tmp_path):
    secrets = tmp_path / "s.toml"
    secrets.write_text('wifi_ssid = "example-network"\nwifi_pass = "short"\nnode_number = "123456"\nnode_password = "x"\n')
    t = client.FakeTransport(fake)
    try:
        values = client.collect_settings(secrets, provisioned=False, ask=no_prompt, ask_plain=no_prompt)
        with pytest.raises(client.ClientError, match="wifi_pass must be empty or 8 to 64 bytes"):
            asyncio.run(client.setup(t, None, values, t.press, reconnect_wait=0))
        assert t._cmd("stored") == ""
    finally:
        t.close()


def test_missing_required_values_are_prompted(client, tmp_path):
    asked = []

    def ask(prompt):
        asked.append(prompt)
        return "example-answer-1"

    values = client.collect_settings(None, provisioned=False, ask=ask, ask_plain=ask)
    assert set(values) == {"wifi_ssid", "wifi_pass", "node_number", "node_password"}
    assert len(asked) == 4
    # A configured board: only what the file says.
    assert client.collect_settings(None, provisioned=True, ask=no_prompt, ask_plain=no_prompt) == {}
