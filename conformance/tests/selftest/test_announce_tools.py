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


def test_generator_refuses_to_write_into_the_repository(generate):
    assert not generate.out_allowed(REPO / "crates" / "clips")
    assert not generate.out_allowed(REPO)
    assert generate.out_allowed(REPO / "target" / "elevenlabs-clips")
    out = subprocess.run(
        [sys.executable, str(GENERATE), "--voice", "example-voice", "--out", str(REPO / "clips"), "--dry-run"],
        capture_output=True, text=True, timeout=30,
    )
    assert out.returncode == 2 and "inside the repository" in out.stderr
    assert not (REPO / "clips").exists()


# -- build_phrases.py: a bank from the AllStar sounds on your own node ---------

BUILD_PHRASES = REPO / "firmware" / "tools" / "build_phrases.py"


@pytest.fixture(scope="module")
def builder():
    return load(BUILD_PHRASES, "asterism_build_phrases")


def fake_sounds(root: Path, builder) -> None:
    """A made-up sounds/en tree: tones, not speech, in the formats a node has
    (raw mu-law .ulaw and .pcm; no .gsm so no decoder is needed)."""
    import math

    def tone(hz: float, loud: int) -> bytes:
        samples = [round(loud * math.sin(2 * math.pi * hz * i / 8000)) for i in range(2400)]
        silence = [0] * 800
        return bytes(builder.ulaw_encode(s) for s in silence + samples + silence)

    (root / "digits").mkdir(parents=True)
    (root / "rpt").mkdir()
    for i in range(10):
        (root / "digits" / f"{i}.ulaw").write_bytes(tone(300 + 50 * i, 30_000))
    for name in ("node", "connected", "remote_disc", "connected-to", "monitor"):
        (root / "rpt" / f"{name}.ulaw").write_bytes(tone(900, 20_000))
    (root / "rpt" / "transceive.pcm").write_bytes(tone(1000, 2_000))
    # connection_failed deliberately missing.


def test_build_from_fake_asl_sounds(tmp_path, builder, phrases):
    fake_sounds(tmp_path / "en", builder)
    clips, rows = builder.build(tmp_path / "en")
    by_name = {r[1]: r for r in rows}
    assert by_name["linked_to"][3] == Path("rpt/connected-to.ulaw")
    assert by_name["disconnected"][3] == Path("rpt/remote_disc.ulaw")
    assert by_name["transceive"][3] == Path("rpt/transceive.pcm")
    # No file: left out (tones and CW for announcements that need it).
    assert by_name["no_links"][3] is None and 15 not in clips
    assert by_name["connection_failed"][3] is None and 13 not in clips
    assert len(clips) == 16
    bank = builder.build_bank(clips)
    assert phrases.check_bank(bank, 0x40000) == (16, len(bank))
    for ident, clip in clips.items():
        pcm = [builder.ULAW_TABLE[b] for b in clip]
        # Never louder than the tones' and CW's -12 dBFS peak (one mu-law
        # step of slack); quiet files are raised, but not past it.
        assert max(abs(v) for v in pcm) <= builder.PEAK_LIMIT + 256, ident
        # Trimmed to 20 ms of silence at each end.
        assert all(abs(v) <= builder.TRIM_THRESHOLD for v in pcm[:150]), ident
    quiet = [builder.ULAW_TABLE[b] for b in clips[17]]  # transceive, recorded quietly
    assert max(abs(v) for v in quiet) > 4_000


def test_build_command_and_listening_file(tmp_path, builder):
    fake_sounds(tmp_path / "en", builder)
    out = subprocess.run(
        [sys.executable, str(BUILD_PHRASES), "--from-asl", str(tmp_path / "en"), "--out", str(tmp_path / "b.bin"),
         "--listen", str(tmp_path / "l.wav")],
        capture_output=True, text=True, timeout=60,
    )
    assert out.returncode == 0, out.stderr
    assert "16 of 18 phrases" in out.stdout
    assert "connection_failed, no_links" in out.stdout
    assert (tmp_path / "b.bin").read_bytes()[:4] == b"ASPB"
    assert (tmp_path / "l.wav").stat().st_size > 10_000
    bad = subprocess.run([sys.executable, str(BUILD_PHRASES), "--from-asl", str(tmp_path)],
                         capture_output=True, text=True, timeout=60)
    assert bad.returncode == 1 and "digits/" in bad.stderr


def test_no_voice_audio_is_committed():
    """Asterism ships no voice audio: no clips or phrase banks in the tree."""
    out = subprocess.run(["git", "ls-files"], cwd=REPO, capture_output=True, text=True, timeout=30)
    if out.returncode != 0:
        pytest.skip("not a git checkout")
    audio = [f for f in out.stdout.splitlines()
             if f.lower().endswith((".ulaw", ".ul", ".gsm", ".pcm", ".wav", ".mp3", ".bin"))
             and not f.startswith(("fuzz/", "conformance/captures/"))]
    assert audio == [], audio
