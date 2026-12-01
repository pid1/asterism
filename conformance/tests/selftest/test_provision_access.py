"""Client accounts and inbound node lists in firmware/tools/provision.py.

The firmware reads these NVS keys with asterism-device-config, whose Rust
tests read `crates/asterism-device-config/tests/fixtures/access-nvs.csv`
back; the first test here checks that file is exactly what provision builds
from the fake `access-secrets.toml` beside it, so the two sides agree. The
validation cases mirror the Rust ones. Every secret here is made up.
"""

from __future__ import annotations

import csv
import importlib.util
import stat
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[3]
PROVISION = REPO / "firmware" / "tools" / "provision.py"
FIXTURES = REPO / "crates" / "asterism-device-config" / "tests" / "fixtures"

BASE = (
    'wifi_ssid = "example-network"\n'
    'wifi_pass = "example-passphrase"\n'
    'node_number = "123456"\n'
    'iax_port = "4569"\n'
)
SECRET_A = "example-a-secret-not-real-0001"
SECRET_B = "example-b-secret-not-real-0002"


@pytest.fixture(scope="module")
def provision():
    spec = importlib.util.spec_from_file_location("asterism_provision_access", PROVISION)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


def write(tmp_path: Path, text: str) -> Path:
    p = tmp_path / "secrets.toml"
    p.write_text(text)
    p.chmod(0o600)
    return p


def test_fixture_matches_what_provision_writes(provision):
    values, clients = provision.collect(FIXTURES / "access-secrets.toml", allow_prompt=False)
    rows = provision.nvs_rows(values, clients)
    with open(FIXTURES / "access-nvs.csv", newline="") as f:
        assert rows == list(csv.reader(f))
    keys = [r[0] for r in rows]
    # The earlier test-client keys become slot 0; the old NVS keys are never written.
    assert "test_user" not in keys and "test_secret" not in keys
    assert keys[-9:] == [f"cl{n}_{k}" for n in range(3) for k in ("user", "secret", "cmd")]
    assert all(len(k) <= 15 for k in keys)


def test_client_tables_are_parsed(provision):
    values, tables = provision.parse_document(
        BASE
        + 'link_allowlist = "123456"\n'
        + "[[client]]\n"
        + 'username = "example-a"\n'
        + f'secret = "{SECRET_A}"\n'
        + "may_command = true\n"
        + "[other]\n"
        + 'callsign = "N0CALL"\n'
        + "[ [client] ]\n"
        + "username = example-b\n"
    )
    assert values["link_allowlist"] == "123456"
    # Keys after an unrelated [section] are top-level again, as before.
    assert values["callsign"] == "N0CALL"
    assert [t.username for t in tables] == ["example-a", "example-b"]
    assert tables[0].secret == SECRET_A and tables[0].may_command
    assert tables[1].secret is None and not tables[1].may_command
    assert provision.parse_secrets(BASE + "[[client]]\nusername = x\n") == provision.parse_document(BASE)[0]


@pytest.mark.parametrize("username, ok", [
    ("example-a", True),
    ("a.b_c-9", True),
    ("x" * 32, True),
    ("x" * 33, False),
    ("has space", False),
    ("a,b", False),
    ("ünïcode", False),
    ("radio", False),
    ("allstar-public", False),
])
def test_username_rules(provision, username, ok):
    assert (provision.username_problem(username) is None) is ok


@pytest.mark.parametrize("secret, ok", [
    ("s" * 23, False),
    ("s" * 24, True),
    ("s" * 128, True),
    ("s" * 129, False),
    ("example secret not real 0001", False),
    ("example-secret-not-real-0001\t", False),
    ("example-secret-not-real-é001", False),
    ("!#$%&()*+,-./:;<=>?@[]^_`{|}~0123", True),
])
def test_secret_rules(provision, secret, ok):
    p = provision.secret_problem(secret)
    assert (p is None) is ok
    if p:
        assert secret not in p


def test_client_problems_name_clients_never_secrets(provision):
    _, tables = provision.parse_document(
        "[[client]]\nusername = example-a\nsecret = example-short-not-real\n"
        "[[client]]\nusername = example-a\nsecret = " + SECRET_B + "\n"
        "[[client]]\nsecret = " + SECRET_A + "\nmay_comand = true\n"
        "[[client]]\nusername = example-c\nsecret = " + SECRET_A + "\nmay_command = maybe\n"
    )
    errs, weak = provision.client_problems(provision.clients_from({}, tables))
    joined = "; ".join(errs + [w for _, w in weak])
    assert 'client "example-a" is listed twice' in errs
    assert "[[client]] number 3: username is missing" in errs
    assert any("unknown key 'may_comand'" in e for e in errs)
    assert 'client "example-c": may_command must be true or false' in errs
    assert [(c.username, w) for c, w in weak] == [("example-a", "secret is shorter than 24 characters")]
    for s in ("example-short-not-real", SECRET_A, SECRET_B):
        assert s not in joined


def test_at_most_eight_clients(provision):
    tables = "".join(f"[[client]]\nusername = example-{i}\nsecret = {SECRET_A}\n" for i in range(9))
    errs, _ = provision.client_problems(provision.clients_from({}, provision.parse_document(tables)[1]))
    assert errs == ["at most 8 client accounts (test_client_user counts as one)"]


@pytest.mark.parametrize("key", ["link_allowlist", "inbound_allow", "inbound_deny"])
def test_node_lists(provision, key):
    values = provision.parse_secrets(BASE)
    assert provision.validate({**values, key: "123456, 123457"}) == []
    for bad in ["", "12345a", "123456,x"]:
        assert provision.validate({**values, key: bad}) == [f"{key} must be comma-separated node numbers"]
    assert provision.KEYS["inbound_allow"][:2] == ("in_allow", "string")
    assert provision.KEYS["inbound_deny"][:2] == ("in_deny", "string")


def test_short_secret_is_refused_without_a_terminal(provision, tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(provision, "interactive", lambda: False)
    p = write(tmp_path, BASE + "[[client]]\nusername = example-a\nsecret = example-short-not-real\n")
    with pytest.raises(provision.ProvisionError) as e:
        provision.collect(p, allow_prompt=True)
    assert 'client "example-a": secret is shorter than 24 characters' in str(e.value)
    assert "run `provision` in a terminal" in str(e.value)
    assert "example-short-not-real" not in str(e.value) + capsys.readouterr().out
    # The file is untouched.
    assert "example-short-not-real" in p.read_text()


def test_generated_secrets_are_saved_not_shown(provision, tmp_path, monkeypatch, capsys):
    """On a terminal, a missing or short secret gets a random one, written
    into that client's table; nothing else in the file changes and the
    secret is never printed."""
    monkeypatch.setattr(provision, "interactive", lambda: True)
    asked = []
    monkeypatch.setattr(provision, "ask", lambda q, hidden, default: asked.append(q) or "y")
    text = (
        BASE
        + "[[client]]\nusername = example-a\nsecret = " + SECRET_A + "\nmay_command = true\n"
        + "\n[[client]]\nusername = example-b\n"
        + "[[client]]\n  username = example-c\n  secret = example-short-not-real\n"
    )
    p = write(tmp_path, text)
    values, clients = provision.collect(p, allow_prompt=True)
    out = capsys.readouterr().out
    assert [c.username for c in clients] == ["example-a", "example-b", "example-c"]
    assert clients[0].secret == SECRET_A and clients[0].may_command
    new_b, new_c = clients[1].secret, clients[2].secret
    for s in (new_b, new_c):
        assert provision.secret_problem(s) is None and len(s) == 32
        assert s not in out and not any(s in q for q in asked)
    assert new_b != new_c
    assert len(asked) == 2 and "example-b" in asked[0] and "example-c" in asked[1]
    after = p.read_text()
    assert stat.S_IMODE(p.stat().st_mode) == 0o600
    assert "example-short-not-real" not in after
    # Only the two secret lines changed: one inserted, one replaced in place.
    assert after.splitlines() == (
        text.splitlines()[:10] + [f'secret = "{new_b}"'] + text.splitlines()[10:13] + [f'  secret = "{new_c}"']
    )
    # A second run finds nothing to do.
    asked.clear()
    assert provision.collect(p, allow_prompt=True)[1][1].secret == new_b
    assert asked == []


def test_declining_generation_stops(provision, tmp_path, monkeypatch):
    monkeypatch.setattr(provision, "interactive", lambda: True)
    monkeypatch.setattr(provision, "ask", lambda q, hidden, default: "n")
    p = write(tmp_path, BASE + "[[client]]\nusername = example-a\n")
    with pytest.raises(provision.ProvisionError, match="secret is missing"):
        provision.collect(p, allow_prompt=True)
    assert "secret" not in p.read_text().split("[[client]]")[1]


def test_revoking_one_client_leaves_the_others(provision, tmp_path):
    three = BASE + "".join(
        f"[[client]]\nusername = example-{n}\nsecret = example-{n}-secret-not-real-000{i}\n"
        for i, n in enumerate("abc")
    )
    p = write(tmp_path, three)
    rows_before = provision.nvs_rows(*provision.collect(p, allow_prompt=False))
    # Delete example-b's table.
    p.write_text(three.replace("[[client]]\nusername = example-b\nsecret = example-b-secret-not-real-0001\n", ""))
    rows_after = provision.nvs_rows(*provision.collect(p, allow_prompt=False))
    clients = lambda rows: {r[3] for r in rows if r[0].endswith("_user")}
    secrets = lambda rows: {r[3] for r in rows if r[0].endswith("_secret")}
    assert clients(rows_after) == {"example-a", "example-c"}
    assert secrets(rows_after) == secrets(rows_before) - {"example-b-secret-not-real-0001"}


def test_earlier_test_client_keys(provision, tmp_path, capsys):
    p = write(tmp_path, BASE + 'test_client_user = "example-client"\n'
              'test_client_secret = "example-secret-not-real-0123456789"\n')
    values, clients = provision.collect(p, allow_prompt=False)
    assert [(c.username, c.may_command, c.legacy) for c in clients] == [("example-client", False, True)]
    rows = provision.nvs_rows(values, clients)
    assert ["cl0_user", "data", "string", "example-client"] in rows
    assert ["cl0_cmd", "data", "u8", "0"] in rows
    # A short one is refused now, with how to fix it.
    p = write(tmp_path, BASE + 'test_client_user = "example-client"\ntest_client_secret = "short-not-real"\n')
    with pytest.raises(provision.ProvisionError) as e:
        provision.collect(p, allow_prompt=False)
    assert "test_client_secret: secret is shorter than 24 characters" in str(e.value)
    assert "short-not-real" not in str(e.value)
    # Empty values count as unset, as before.
    p = write(tmp_path, BASE + 'test_client_user = ""\ntest_client_secret = ""\n')
    assert provision.collect(p, allow_prompt=False)[1] == []
    # Same username as a [[client]]: refused.
    p = write(tmp_path, BASE + 'test_client_user = "example-a"\ntest_client_secret = "' + SECRET_B + '"\n'
              "[[client]]\nusername = example-a\nsecret = " + SECRET_A + "\n")
    with pytest.raises(provision.ProvisionError, match='client "example-a" is listed twice'):
        provision.collect(p, allow_prompt=False)


def test_saved_answers_go_before_the_client_tables(provision, tmp_path):
    p = write(tmp_path, "[[client]]\nusername = example-a\nsecret = " + SECRET_A + "\n")
    provision.save_answers(p, {"wifi_ssid": "example-network"})
    values, tables = provision.parse_document(p.read_text())
    assert values == {"wifi_ssid": "example-network"}
    assert tables[0].values == {"username": "example-a", "secret": SECRET_A}
    assert stat.S_IMODE(p.stat().st_mode) == 0o600
