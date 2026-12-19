"""Self-tests for firmware/tools/harden.py: the plan, the keys, the eFuse
simulation (virtual eFuses only) and `apply`'s refusal to touch a board
without --execute. Nothing here opens a serial port or burns a real
eFuse: `apply` is only ever run as a dry run with `subprocess.run` and
`input` replaced by functions that fail the test if called.

The key and simulation tests need esptool's espefuse and espsecure (ESP-IDF's
Python in firmware/.embuild after a firmware build, or
firmware/tools/requirements-provision.txt); without them they are skipped.
Keys are made in pytest's temporary directory, never in the repository."""

from __future__ import annotations

import argparse
import importlib.util
import os
import stat
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
HARDEN = ROOT / "firmware" / "tools" / "harden.py"


@pytest.fixture(scope="module")
def harden():
    spec = importlib.util.spec_from_file_location("asterism_harden", HARDEN)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture
def state(harden, tmp_path, monkeypatch):
    """Key files in a temporary directory, never firmware/hardening.local."""
    d = tmp_path / "hardening"
    monkeypatch.setattr(harden, "STATE", d)
    for name, file in (("FE_KEY", "flash-encryption-key.bin"), ("NVS_KEY", "nvs-keys.bin"),
                       ("SB_KEY", "secure-boot-signing-key.pem"), ("SB_PUB", "secure-boot-public-key.pem"),
                       ("SB_DIGEST", "secure-boot-key-digest.bin")):
        monkeypatch.setattr(harden, name, d / file)
    return d


def tools_available(harden) -> bool:
    try:
        harden.tool_python()
        return True
    except harden.HardenError:
        return False


def args(**kw) -> argparse.Namespace:
    base = dict(command="plan", dir=None, mode=None, board="generic", port=None, execute=False,
                features=None, secrets=None, secure_boot=False, upgrade=False)
    base.update(kw)
    return argparse.Namespace(**base)


CHIPS = {"generic": "esp32s3", "magtag": "esp32s2"}


# -- the eFuse lists -------------------------------------------------------

@pytest.mark.parametrize("chip", ["esp32s3", "esp32s2"])
@pytest.mark.parametrize("mode", ["release", "development"])
def test_secure_boot_burns(harden, chip, mode):
    sb = harden.sb_burns(chip, mode)
    names = [n for n, *_ in sb]
    # Unused digest slots revoked first, SECURE_BOOT_EN last (ESP-IDF's order).
    assert names[:2] == ["SECURE_BOOT_KEY_REVOKE1", "SECURE_BOOT_KEY_REVOKE2"]
    assert names[-1] == "SECURE_BOOT_EN"
    assert "SECURE_BOOT_KEY_REVOKE0" not in names  # slot 0 holds the owner's digest
    assert ("ENABLE_SECURITY_DOWNLOAD" in names) == (mode == "release")
    assert "SOFT_DIS_JTAG" in names
    if chip == "esp32s3":
        assert {"DIS_DIRECT_BOOT", "DIS_USB_JTAG", "DIS_PAD_JTAG"} <= set(names)
    else:
        assert {"DIS_BOOT_REMAP", "DIS_LEGACY_SPI_BOOT", "HARD_DIS_JTAG"} <= set(names)
    # Every entry says who burns it and what it makes permanent.
    assert all(who == "bootloader" and what for _n, _v, who, what in sb)
    # Nothing is burned twice: the flash encryption stage drops what the
    # Secure Boot stage already burned, and keeps everything else.
    fe = harden.fe_burns(chip, mode, True)
    assert not {n for n, *_ in fe} & set(names)
    assert {n for n, *_ in fe} | set(names) >= {n for n, *_ in harden.burns(chip, mode)}
    # Without Secure Boot, nothing changes from flash encryption alone.
    assert harden.fe_burns(chip, mode, False) == harden.burns(chip, mode)
    assert [n for n, _ in harden.write_protect(mode, False)] == harden.WRITE_PROTECT[mode]
    assert [n for n, _ in harden.write_protect(mode, True)][0] == "RD_DIS"


def test_signed_bootloader_room(harden):
    # A signed image is padded to a sector, then one signature sector.
    assert harden.signed_size(1) == 0x2000
    assert harden.signed_size(0x6000) == 0x7000
    assert harden.signed_size(0x6001) == 0x8000
    # The S3's bootloader at 0x0 has 0x8000 to the partition table, the
    # S2's at 0x1000 has 0x7000.
    for board, room in (("generic", 0x8000), ("magtag", 0x7000)):
        assert harden.PARTITION_TABLE - harden.BOARDS[board]["boot"] == room


def test_published_builds_stay_fuse_free(harden):
    """Secure Boot is only in the hardened overlay, never in the defaults
    a normal or published build uses; and the overlay leaves out every
    option that would weaken it or put a key path in the sdkconfig."""
    fw = ROOT / "firmware"
    for f in fw.glob("sdkconfig.defaults*"):
        text = f.read_text()
        for opt in harden.FUSE_OPTIONS:
            assert f"\n{opt}=y" not in "\n" + text, f"{opt} in {f.name}"
    sb = harden.sdkconfig_values(fw / "sdkconfig.hardened-secureboot")
    assert sb.get("CONFIG_SECURE_BOOT") == "y"
    assert sb.get("CONFIG_SECURE_BOOT_V2_ENABLED") == "y"
    assert sb.get("CONFIG_SECURE_SIGNED_APPS_RSA_SCHEME") == "y"
    assert "CONFIG_SECURE_BOOT_BUILD_SIGNED_BINARIES" not in sb
    assert "CONFIG_SECURE_BOOT_SIGNING_KEY" not in sb
    for opt in harden.SB_INSECURE:
        assert opt not in sb
    # check-build, which build-firmware runs, refuses any Secure Boot option.
    assert {"CONFIG_SECURE_BOOT", "CONFIG_SECURE_BOOT_V2_ENABLED"} <= set(harden.FUSE_OPTIONS)


# -- plan ------------------------------------------------------------------

@pytest.mark.parametrize("board", ["generic", "magtag"])
def test_plan_lists_every_secure_boot_efuse_in_order(harden, capsys, board):
    assert harden.cmd_plan(args(board=board, secure_boot=True)) == 0
    out = capsys.readouterr().out
    chip = CHIPS[board]
    assert "burn_key_digest BLOCK_KEY1 secure-boot-public-key.pem SECURE_BOOT_DIGEST0" in out
    assert "dry run" in out
    for mode in ("release", "development"):
        section = out.split(f"--mode {mode}, Secure Boot stage")[1]
        pos = -1
        for name, value, _who, what in harden.sb_burns(chip, mode):
            line = f"{name} = {value}"
            assert line in section, line
            assert what in section
            assert section.index(line) > pos, f"{name} out of order"
            pos = section.index(line)
        assert "write-protect RD_DIS" in section


def test_plan_without_secure_boot_burns_none(harden, capsys):
    assert harden.cmd_plan(args()) == 0
    out = capsys.readouterr().out
    assert "SECURE_BOOT_EN" not in out and "burn_key_digest" not in out
    assert "--secure-boot" in out  # says how to see it


# -- apply refuses without --execute -----------------------------------------

def _no_board(monkeypatch, harden):
    def refuse(*a, **k):
        raise AssertionError(f"apply ran a command without --execute: {a}")

    monkeypatch.setattr(harden.subprocess, "run", refuse)
    monkeypatch.setattr("builtins.input", refuse)
    monkeypatch.setattr(harden, "tool_python", lambda: "python")


@pytest.mark.parametrize("board", ["generic", "magtag"])
@pytest.mark.parametrize("mode", ["release", "development"])
def test_apply_is_a_dry_run_without_execute(harden, state, capsys, monkeypatch, board, mode):
    _no_board(monkeypatch, harden)
    a = args(command="apply", board=board, mode=mode, port="/dev/example-port", secure_boot=True)
    assert harden.cmd_apply(a) == 0
    out = capsys.readouterr().out
    assert "DRY RUN: nothing was run" in out
    assert "burn_key BLOCK_KEY0" in out
    assert "burn_key_digest BLOCK_KEY1" in out and "SECURE_BOOT_DIGEST0" in out
    # The public key goes to espefuse, never the private signing key.
    assert "secure-boot-public-key.pem" in out and "secure-boot-signing-key.pem" not in out
    # Signed images, flashed with their headers as built.
    assert "bootloader-signed.bin" in out and "-signed.bin" in out
    assert "--flash_size keep" in out
    assert "verify_signature --version 2" in out
    for name, value, *_ in harden.sb_burns(CHIPS[board], mode):
        assert f"{name}={value}" in out
    # Only the given port, and never a virtual eFuse file on a board command.
    assert "--virt" not in out
    assert out.count("--port /dev/example-port") >= 4


def test_apply_needs_mode_and_port(harden, state, monkeypatch):
    _no_board(monkeypatch, harden)
    with pytest.raises(harden.HardenError, match="--mode"):
        harden.cmd_apply(args(command="apply", port="/dev/example-port", secure_boot=True))
    with pytest.raises(harden.HardenError, match="--port"):
        harden.cmd_apply(args(command="apply", mode="release", secure_boot=True))


def test_espefuse_needs_exactly_one_target(harden, monkeypatch):
    monkeypatch.setattr(harden, "tool_python", lambda: "python")
    with pytest.raises(harden.HardenError):
        harden.espefuse(["summary"], chip="esp32s3")
    with pytest.raises(harden.HardenError):
        harden.espefuse(["summary"], chip="esp32s3", virtual_file=Path("x"), port="/dev/example-port")


def test_build_needs_the_secure_boot_key_first(harden, state, tmp_path, monkeypatch):
    _no_board(monkeypatch, harden)
    own = tmp_path / "own.pub.pem"
    own.write_text("not the development key\n")
    monkeypatch.setenv("ASTERISM_OTA_PUBKEY_FILE", str(own))
    with pytest.raises(harden.HardenError, match="harden keys"):
        harden.cmd_build(args(command="build", mode="release", secure_boot=True))


# -- keys and simulate (espsecure/espefuse; virtual eFuses only) -------------

def test_keys_makes_private_files(harden, state, capsys):
    if not tools_available(harden):
        pytest.skip("esptool (espefuse, espsecure) not installed")
    assert harden.cmd_keys(args(command="keys")) == 0
    mode = lambda p: stat.S_IMODE(p.stat().st_mode)
    assert mode(state) == 0o700
    for private in (harden.FE_KEY, harden.NVS_KEY, harden.SB_KEY):
        assert mode(private) == 0o600, private
    assert harden.SB_KEY.read_text().startswith("-----BEGIN")
    assert harden.SB_PUB.read_text().startswith("-----BEGIN PUBLIC KEY-----")
    assert len(harden.SB_DIGEST.read_bytes()) == 32
    assert not any(p.name.startswith(".sbkey-") for p in state.iterdir())
    out = capsys.readouterr().out
    assert "PRIVATE KEY" not in out  # never printed
    # A second run keeps every key (never overwritten).
    before = {p.name: p.read_bytes() for p in state.iterdir()}
    assert harden.cmd_keys(args(command="keys")) == 0
    assert {p.name: p.read_bytes() for p in state.iterdir()} == before
    assert "keep: " in capsys.readouterr().out


def test_signed_images_are_checked_against_the_owner_key(harden, state, tmp_path):
    if not tools_available(harden):
        pytest.skip("esptool (espefuse, espsecure) not installed")
    import subprocess
    assert harden.cmd_keys(args(command="keys")) == 0
    py = harden.tool_python()
    img = tmp_path / "image.bin"
    img.write_bytes(os.urandom(3 * 4096))
    signed = tmp_path / "image-signed.bin"
    subprocess.run([py, "-m", "espsecure", "sign_data", "--version", "2", "--keyfile", str(harden.SB_KEY),
                    "--output", str(signed), str(img)], check=True, capture_output=True)
    harden.check_signed(signed, "test image")
    assert harden.sig_block_digest(signed) == harden.SB_DIGEST.read_bytes()
    # Signed with another key: refused before anything could be burned.
    other = tmp_path / "other.pem"
    subprocess.run([py, "-m", "espsecure", "generate_signing_key", "--version", "2", "--scheme", "rsa3072",
                    str(other)], check=True, capture_output=True)
    wrong = tmp_path / "image-wrong.bin"
    subprocess.run([py, "-m", "espsecure", "sign_data", "--version", "2", "--keyfile", str(other),
                    "--output", str(wrong), str(img)], check=True, capture_output=True)
    with pytest.raises(harden.HardenError, match="does not verify"):
        harden.check_signed(wrong, "test image")
    # Not signed at all.
    with pytest.raises(harden.HardenError):
        harden.check_signed(img, "test image")


@pytest.mark.parametrize("board", ["generic", "magtag"])
@pytest.mark.parametrize("mode", ["release", "development"])
def test_simulate_secure_boot_on_virtual_efuses(harden, capsys, monkeypatch, board, mode):
    if not tools_available(harden):
        pytest.skip("esptool (espefuse, espsecure) not installed")
    real_run = harden.run

    def only_virtual(cmd, **kw):
        if "espefuse" in cmd:
            assert "--virt" in cmd and "--port" not in cmd, cmd
        assert not any(str(c).startswith("/dev/") for c in cmd), cmd
        return real_run(cmd, **kw)

    monkeypatch.setattr(harden, "run", only_virtual)
    assert harden.cmd_simulate(args(command="simulate", board=board, mode=mode, secure_boot=True)) == 0
    out = capsys.readouterr().out
    assert "simulation passed" in out
    assert "SECURE_BOOT_EN: False -> True" in out
    assert "KEY_PURPOSE_1: USER -> SECURE_BOOT_DIGEST0" in out


# -- upgrade: development mode to release mode with Secure Boot ---------------

def test_upgrade_burns_only_what_development_mode_left(harden):
    # The bootloader's flash encryption stage never runs on an encrypted
    # board, so the upgrade burns release mode's own eFuses; Secure
    # Download Mode is left to the Secure Boot stage.
    assert [(n, v) for n, v, *_ in harden.upgrade_burns("esp32s3")] == [
        ("SPI_BOOT_CRYPT_CNT", "7"), ("DIS_DOWNLOAD_MANUAL_ENCRYPT", "1")]
    first = [n for n, *_ in harden.upgrade_first_boot("esp32s3")]
    assert first[-1] == "SECURE_BOOT_EN" and "ENABLE_SECURITY_DOWNLOAD" in first
    dev = {n for n, *_ in harden.burns("esp32s3", "development")}
    assert not dev & set(first), "the first boot list must leave out what development mode burned"


def test_upgrade_is_a_dry_run_without_execute(harden, state, capsys, monkeypatch):
    _no_board(monkeypatch, harden)
    a = args(command="upgrade", board="nanit", mode="release", port="/dev/example-port", secure_boot=True)
    assert harden.cmd_upgrade(a) == 0
    out = capsys.readouterr().out
    assert "DRY RUN: nothing was run" in out
    assert "burn_key BLOCK_KEY0" not in out, "the flash encryption key is already burned"
    assert "burn_key_digest BLOCK_KEY1" in out and "SECURE_BOOT_DIGEST0" in out
    assert "burn_efuse SPI_BOOT_CRYPT_CNT 7 DIS_DOWNLOAD_MANUAL_ENCRYPT 1" in out
    # The key file is checked against the board before anything is written.
    assert "decrypt_flash_data --aes_xts" in out and "read_flash 0x0 0x1000" in out
    # Signed images, encrypted by the chip; settings as they are.
    assert "--encrypt-files 0x0" in out and "bootloader-signed.bin" in out and "-signed.bin" in out
    assert "secure-boot-signing-key.pem" not in out
    assert "--virt" not in out


@pytest.mark.parametrize("kw", [dict(mode="development", secure_boot=True), dict(mode="release", secure_boot=False),
                                dict(mode="release", secure_boot=True, board="magtag")])
def test_upgrade_is_only_to_release_with_secure_boot_on_the_s3(harden, state, monkeypatch, kw):
    _no_board(monkeypatch, harden)
    base = dict(command="upgrade", board="nanit", port="/dev/example-port")
    base.update(kw)
    with pytest.raises(harden.HardenError):
        harden.cmd_upgrade(args(**base))


def test_the_key_check_wants_an_s3_image(harden, tmp_path):
    good = tmp_path / "good.bin"
    good.write_bytes(bytes([0xE9, 3, 2, 0x4F]) + bytes(8) + (9).to_bytes(2, "little") + bytes(4096))
    harden.check_board_key(good, "esp32s3")
    # Blank, ciphertext-like (decrypted with the wrong key), another chip's image.
    for bad in (bytes(4096), b"\x00" + os.urandom(4095),
                bytes([0xE9, 3, 2, 0x4F]) + bytes(8) + (2).to_bytes(2, "little") + bytes(4096)):
        f = tmp_path / "bad.bin"
        f.write_bytes(bad)
        with pytest.raises(harden.HardenError, match="not the key"):
            harden.check_board_key(f, "esp32s3")


def test_simulate_upgrade_on_virtual_efuses(harden, capsys, monkeypatch):
    if not tools_available(harden):
        pytest.skip("esptool (espefuse, espsecure) not installed")
    real_run = harden.run

    def only_virtual(cmd, **kw):
        if "espefuse" in cmd:
            assert "--virt" in cmd and "--port" not in cmd, cmd
        assert not any(str(c).startswith("/dev/") for c in cmd), cmd
        return real_run(cmd, **kw)

    monkeypatch.setattr(harden, "run", only_virtual)
    a = args(command="simulate", board="nanit", mode="release", secure_boot=True)
    a.upgrade = True
    assert harden.cmd_simulate(a) == 0
    out = capsys.readouterr().out
    assert "upgrade simulation passed" in out
    assert "SECURE_BOOT_EN: False -> True" in out
    assert "DIS_DOWNLOAD_MANUAL_ENCRYPT: False -> True" in out
