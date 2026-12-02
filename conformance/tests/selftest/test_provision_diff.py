"""`provision` never silently discards settings made on the device: it reads
the board's NVS, compares it with what it is about to write, names what
would be lost (never values; client accounts by username), and needs a
confirmation or --yes. `--export` writes the board's non-secret settings in
secrets.toml form. Fake NVS images come from ESP-IDF's own generator when it
is installed; the comparison itself is tested without it.

Only made-up values."""

from __future__ import annotations

import importlib.util
import tempfile
from pathlib import Path

import pytest

PROVISION = Path(__file__).resolve().parents[3] / "firmware" / "tools" / "provision.py"
PASS = "fake-wifi-passphrase-31"
SECRET_A = "fake-client-secret-not-real-aaaa1111"
SECRET_B = "fake-client-secret-not-real-bbbb2222"
BASE = {"wifi_ssid": "example-network", "wifi_pass": PASS, "node_number": "123456", "iax_port": "4569"}


@pytest.fixture(scope="module")
def provision():
    spec = importlib.util.spec_from_file_location("asterism_provision_diff", PROVISION)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


def client(p, user, secret, cmd=False):
    c = p.ClientTable(f"[[client]] {user}")
    c.values = {"username": user, "secret": secret, "may_command": "true" if cmd else "false"}
    return c


def entries(p, values, clients):
    return p.rows_to_entries(p.nvs_rows(values, clients))


def test_same_settings_mean_nothing_to_confirm(provision):
    file = entries(provision, BASE, [client(provision, "example-phone", SECRET_A)])
    board = {"asterism": dict(file)}
    assert provision.settings_diff(board, file, "kept") == ([], [])


def test_device_changes_are_named_never_valued(provision):
    p = provision
    file = entries(p, {**BASE, "callsign": "N0CALL"}, [client(p, "example-phone", SECRET_A)])
    board_ns = entries(p, {**BASE, "callsign": "N0CALM", "echo_test": "true"}, [
        client(p, "example-phone", SECRET_B, cmd=True),
        client(p, "example-tablet", SECRET_A),
    ])
    board_ns["webui_admin"] = "pbkdf2-sha256$20000$" + "00" * 16 + "$" + "11" * 32
    missing, changed = p.settings_diff({"asterism": board_ns, "ota": {"auto": 1}}, file, "reset")
    assert 'client account "example-tablet"' in missing
    assert "echo_test" in missing
    assert any("web UI admin password" in m for m in missing)
    assert any("automatic updates" in m for m in missing)
    assert "callsign" in changed
    assert 'client account "example-phone" (secret)' in changed
    assert 'client account "example-phone" (may_command)' in changed
    text = " ".join(missing + changed)
    for v in (SECRET_A, SECRET_B, PASS, "N0CALM", "N0CALL"):
        assert v not in text
    # The admin password carried over is not a change.
    missing, _ = p.settings_diff({"asterism": board_ns}, file, "kept")
    assert not any("admin" in m for m in missing)


def test_a_client_in_another_slot_is_the_same_account(provision):
    p = provision
    a, b = client(p, "example-phone", SECRET_A), client(p, "example-tablet", SECRET_B)
    assert p.settings_diff({"asterism": entries(p, BASE, [a, b])}, entries(p, BASE, [b, a]), "kept") == ([], [])


def test_confirmation_is_needed(provision, monkeypatch, capsys):
    p = provision
    monkeypatch.setattr(p, "interactive", lambda: False)
    with pytest.raises(p.ProvisionError, match="--yes"):
        p.confirm_discard(['client account "example-tablet"'], [], yes=False)
    p.confirm_discard(['client account "example-tablet"'], [], yes=True)
    monkeypatch.setattr(p, "interactive", lambda: True)
    monkeypatch.setattr(p, "ask", lambda *a: "n")
    with pytest.raises(p.ProvisionError, match="unchanged"):
        p.confirm_discard([], ["callsign"], yes=False)
    monkeypatch.setattr(p, "ask", lambda *a: "y")
    p.confirm_discard([], ["callsign"], yes=False)
    out = capsys.readouterr().out
    assert 'on the board, not in your file: client account "example-tablet"' in out
    assert "changed (your file differs from the board): callsign" in out


def test_export_has_no_secrets(provision):
    p = provision
    ns = entries(p, {**BASE, "node_password": "fake-node-password-77", "echo_test": "true"}, [
        client(p, "example-phone", SECRET_A, cmd=True)])
    ns["webui_admin"] = "pbkdf2-sha256$20000$" + "00" * 16 + "$" + "11" * 32
    text = p.export_text({"asterism": ns, "ota": {"auto": 1}})
    for v in (PASS, SECRET_A, "fake-node-password-77", "pbkdf2"):
        assert v not in text
    assert 'wifi_ssid = "example-network"' in text
    assert 'echo_test = "true"' in text
    assert "# wifi_pass: on the board, a secret; not exported" in text
    assert "web_admin_password" in text and "automatic updates are on" in text
    assert '[[client]]\nusername = "example-phone"' in text
    # It parses back as a secrets file (without the secrets).
    values, tables = p.parse_document(text)
    assert values["node_number"] == "123456"
    assert tables[0].username == "example-phone" and tables[0].secret is None


def test_board_images_round_trip(provision):
    """Real NVS images from ESP-IDF's generator: read back, diffed."""
    p = provision
    try:
        p.nvs_python()
    except p.ProvisionError:
        pytest.skip("ESP-IDF's NVS partition generator is not installed")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "board").mkdir()
        board_clients = [client(p, "example-phone", SECRET_A), client(p, "example-tablet", SECRET_B)]
        img = p.build_image({**BASE, "echo_test": "true"}, board_clients, tmp / "board", 0x10000).read_bytes()
        board = p.nvs_read(img)
        assert board["asterism"]["wifi_ssid"] == "example-network"
        assert board["asterism"]["echo_test"] == 1
        assert board["asterism"]["iax_port"] == 4569
        file = entries(p, BASE, [client(p, "example-phone", SECRET_A)])
        missing, changed = p.settings_diff(board, file, "kept")
        assert missing == ["echo_test", 'client account "example-tablet"']
        assert changed == []
        assert p.nvs_read(b"\xff" * 0x10000) == {}
