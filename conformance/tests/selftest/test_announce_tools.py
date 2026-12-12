"""Announcement tooling: the `announce` provisioning keys in
firmware/tools/provision.py, the phrase-clip generator
(crates/asterism-plugin-announce/tools/generate_clips.py: its pins and dry
run only; rendering needs Piper and a download, so it is not run here), the
committed voice's NOTICE, and flash_phrases.py. Made-up values only."""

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


def test_voice_and_engine_are_pinned(generate):
    import re

    assert re.fullmatch(r"[0-9a-f]{40}", generate.VOICE_REVISION)
    assert set(generate.VOICE_FILES) == {"en_US-ljspeech-high.onnx", "en_US-ljspeech-high.onnx.json"}
    assert all(re.fullmatch(r"[0-9a-f]{64}", h) for h in generate.VOICE_FILES.values())
    assert generate.VOICE_REVISION in generate.voice_url("x")
    # Every requirement is an exact version with hashes (pip --require-hashes).
    reqs = generate.REQUIREMENTS.read_text()
    pins = re.findall(r"^([A-Za-z0-9_.-]+)==(\S+) \\$", reqs, re.M)
    assert ("piper-tts", "1.9.1") in pins
    for name, _ in pins:
        block = reqs.split(f"{name}==", 1)[1].split("\n\n", 1)[0]
        assert "--hash=sha256:" in block, name
    # The venv and voice cache live under the gitignored target/.
    assert generate.VENV.parts[-2] == "target" and generate.CACHE.parts[-2] == "target"
    # Same peak as the tones and CW, same trimming as `phrasebank build`.
    assert generate.PEAK_LIMIT == 8_231
    assert (generate.TRIM_THRESHOLD, generate.TRIM_KEEP) == (330, 160)


def test_dry_run_installs_and_downloads_nothing(tmp_path):
    out = subprocess.run(
        [sys.executable, str(GENERATE), "--out", str(tmp_path / "clips"), "--bank", str(tmp_path / "b.bin"),
         "--dry-run"],
        capture_output=True, text=True, timeout=30,
    )
    assert out.returncode == 0, out.stderr
    assert "18 phrases, voice en_US-ljspeech-high" in out.stdout
    assert not (tmp_path / "clips").exists()


def test_committed_voice_has_a_notice():
    voice = REPO / "crates" / "asterism-plugin-announce" / "voice"
    notice = (voice / "NOTICE").read_text()
    for want in ("en_US-ljspeech-high", "MIT", "LJ Speech", "public domain", "Piper",
                 "GPL-3.0-or-later", "espeak-ng", "BSD-3-Clause"):
        assert want in notice, want
    names = {p.stem for p in (voice / "clips").glob("*.ulaw")}
    assert len(names) == 18
    # No engine or venv files in the repository.
    assert not list(voice.rglob("*.onnx*"))


# -- flash_phrases.py: the `phrases` partition ---------------------------------

FLASH_PHRASES = REPO / "firmware" / "tools" / "flash_phrases.py"


@pytest.fixture(scope="module")
def phrases():
    return load(FLASH_PHRASES, "asterism_flash_phrases")


def make_bank(clips: dict[int, bytes]) -> bytes:
    """A bank built the way bank::build does (independent of the Rust code)."""
    import struct
    import zlib

    ids = sorted(clips)
    index, data = b"", b""
    for i in ids:
        index += struct.pack("<HHII", i, 0, len(data), len(clips[i]))
        data += clips[i]
    body = index + data
    return b"ASPB" + struct.pack("<HBBHHII", 1, 1, 0, len(ids), 0, len(data), zlib.crc32(body)) + body


def test_partition_layout(phrases):
    assert phrases.partition("phrases") == (0x620000, 0x40000)
    # Appended after the app slots: the earlier offsets are unchanged.
    assert phrases.partition("nvs") == (0x9000, 0x10000)
    assert phrases.partition("ota_0") == (0x20000, 0x300000)
    assert phrases.partition("ota_1") == (0x320000, 0x300000)


def test_bank_checks(phrases):
    good = make_bank({0: b"\x01\x02", 10: b"\x03" * 100})
    assert phrases.check_bank(good, 0x40000) == (2, len(good))
    assert phrases.check_bank(good + b"\xff" * 4096, 0x40000) == (2, len(good))
    for bad, why in [
        (b"\xff" * 64, "magic"),
        (good[:-1], "truncated"),
        (good[:-1] + bytes([good[-1] ^ 1]), "checksum"),
        (good[:4] + b"\x02" + good[5:], "version"),
    ]:
        with pytest.raises(phrases.PhrasesError, match=why):
            phrases.check_bank(bad, 0x40000)
    with pytest.raises(phrases.PhrasesError, match="holds"):
        phrases.check_bank(make_bank({0: b"\x00" * 300_000}), 0x40000)


def test_dry_runs_name_the_partition(tmp_path):
    bank = tmp_path / "bank.bin"
    bank.write_bytes(make_bank({1: b"\x05" * 10}))
    out = subprocess.run([sys.executable, str(FLASH_PHRASES), str(bank), "--dry-run"],
                         capture_output=True, text=True, timeout=30)
    assert out.returncode == 0, out.stderr
    assert "CRC ok" in out.stdout and "write-bin --non-interactive 0x620000" in out.stdout
    out = subprocess.run([sys.executable, str(FLASH_PHRASES), "--erase", "--dry-run"],
                         capture_output=True, text=True, timeout=30)
    assert out.returncode == 0, out.stderr
    assert "erase-region --non-interactive 0x620000 0x40000" in out.stdout
    bad = tmp_path / "bad.bin"
    bad.write_bytes(b"\xff" * 64)
    out = subprocess.run([sys.executable, str(FLASH_PHRASES), str(bad), "--dry-run"],
                         capture_output=True, text=True, timeout=30)
    assert out.returncode == 1 and "bad magic" in out.stderr


def test_images_must_end_below_the_partition(tmp_path, phrases):
    small = tmp_path / "merged.bin"
    small.write_bytes(b"\0" * 1000)
    phrases.check_images([str(small)])
    big = tmp_path / "huge.bin"
    with open(big, "wb") as f:
        f.truncate(0x620001)
    with pytest.raises(phrases.PhrasesError, match="overwrite"):
        phrases.check_images([str(big)])
