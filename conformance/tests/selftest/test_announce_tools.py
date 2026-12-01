"""Announcement tooling: the `announce` provisioning keys in
firmware/tools/provision.py, and the phrase-clip generation script
(crates/asterism-plugin-announce/tools/generate_clips.py), which is never
run against the service here: only its dry run and the request it would
build. Made-up values only."""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[3]
PROVISION = REPO / "firmware" / "tools" / "provision.py"
GENERATE = REPO / "crates" / "asterism-plugin-announce" / "tools" / "generate_clips.py"
BASE = {"wifi_ssid": "example-network", "wifi_pass": "example-passphrase", "node_number": "123456"}


def load(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def provision():
    return load(PROVISION, "asterism_provision_announce")


@pytest.fixture(scope="module")
def generate():
    return load(GENERATE, "asterism_generate_clips")


@pytest.mark.parametrize("values,ok", [
    ({}, True),
    ({"announce": "false"}, True),
    ({"announce": "true", "announce_mode": "all"}, True),
    ({"announce_mode": "local"}, True),
    ({"announce": "maybe"}, False),
    ({"announce_mode": "everyone"}, False),
    ({"announce_mode": "ALL"}, False),
])
def test_announce_keys(provision, values, ok):
    errs = provision.validate({**BASE, **values})
    assert (errs == []) == ok, errs
    assert provision.KEYS["announce_mode"][0] == "announce_mode"
    assert all(len(nvs) <= 15 for nvs, _, _ in provision.KEYS.values())


def test_word_list_matches_the_plugin(generate):
    phrases = generate.read_word_list()
    assert [i for i, _, _ in phrases] == list(range(18))
    assert ("connection_failed", "connection failed") in [(n, t) for _, n, t in phrases]


def test_key_goes_in_a_header_only(generate):
    key = "example-key-not-real-0123"
    r = generate.request("example-voice", "example-model", "node", key)
    assert key not in r.full_url
    assert key not in r.data.decode()
    assert r.get_header("Xi-api-key") == key
    assert "output_format=ulaw_8000" in r.full_url


def test_dry_run_needs_no_key_and_makes_no_request(tmp_path):
    env = {"PATH": "/usr/bin:/bin"}  # no ELEVENLABS_API_KEY
    out = subprocess.run(
        [sys.executable, str(GENERATE), "--voice", "example-voice", "--out", str(tmp_path / "clips"), "--dry-run"],
        capture_output=True, text=True, env=env, timeout=30,
    )
    assert out.returncode == 0, out.stderr
    assert "18 clip(s) to generate" in out.stdout
    assert not (tmp_path / "clips").exists()


def test_refuses_without_a_key(tmp_path):
    out = subprocess.run(
        [sys.executable, str(GENERATE), "--voice", "example-voice", "--out", str(tmp_path / "clips")],
        capture_output=True, text=True, env={"PATH": "/usr/bin:/bin"}, timeout=30,
    )
    assert out.returncode == 2
    assert "ELEVENLABS_API_KEY" in out.stderr
