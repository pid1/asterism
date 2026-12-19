#!/usr/bin/env python3
"""Hardening a board: flash encryption, encrypted settings and, optionally,
Secure Boot v2. Opt-in.

  !!!  Hardening burns eFuses. eFuses are one-time bits in the chip:   !!!
  !!!  nothing (no reflash, no erase, no tool) can ever undo them.     !!!

Published images burn no fuses; a board stays as it was unless its owner
runs `harden apply --execute` and types the confirmation. Everything else
here only reports, builds or simulates:

  harden [plan]       what hardening would do to a board, step by step (the default)
  harden keys         make the flash encryption key, NVS keys and Secure Boot
                      signing key on this computer
  harden build        build the hardened firmware (your own update key required)
  harden simulate     run the eFuse steps against a VIRTUAL eFuse file (no board)
  harden apply        print the exact commands for a board (a dry run) ...
  harden apply --execute   ... or run them, after a typed confirmation
  harden upgrade      take a board hardened in development mode to release mode
                      with Secure Boot (a dry run unless --execute)
  harden check-build DIR   fail if a normal build's sdkconfig would burn eFuses

Options: --mode release|development (required for build, simulate and apply;
the plan shows both), --board generic|e290|nanit|magtag (default generic),
--secure-boot (add Secure Boot v2 to plan, build, simulate and apply),
--port P.

What a hardened board gets (docs/security.md, "Hardening"):

- flash encryption (XTS-AES-128) with a key this tool generates on your
  computer and burns into BLOCK_KEY0 (you keep the key file: with it, the
  board can be recovered over USB with pre-encrypted images);
- encrypted NVS: the Wi-Fi passphrase, node password and test client secret
  are stored encrypted, with XTS keys in the `nvs_keys` partition (itself
  protected by flash encryption); this tool generates those keys too, so
  `provision` keeps working: it encrypts the settings with them;
- a firmware build whose board id ends in `-hardened`: it takes updates only
  for hardened builds, signed with your own key (never the public
  development key);
- with --secure-boot, also Secure Boot v2 (RSA-3072, the only scheme the
  ESP32-S3 and ESP32-S2 ROMs verify): the digest of your Secure Boot public
  key is burned into BLOCK_KEY1, and from the first boot on the chip runs
  only a bootloader and apps signed with your Secure Boot key. Such a build's
  board id ends in `-hardened-sb`; its updates carry both signatures (Secure
  Boot over the image, Ed25519 over the manifest; docs/updates.md).

Key files live in firmware/hardening.local/ (gitignored), private ones mode
600. Back them up somewhere safe and offline. Lose the Secure Boot signing
key and a Secure Boot board can never run new firmware again.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parent.parent
REPO = FIRMWARE.parent
# ASTERISM_HARDENING_DIR moves the key files (tests, or keys kept on a
# removable drive); the default is firmware/hardening.local/.
STATE = Path(os.environ.get("ASTERISM_HARDENING_DIR") or FIRMWARE / "hardening.local").resolve()
FE_KEY = STATE / "flash-encryption-key.bin"
NVS_KEY = STATE / "nvs-keys.bin"
SB_KEY = STATE / "secure-boot-signing-key.pem"     # private, RSA-3072
SB_PUB = STATE / "secure-boot-public-key.pem"      # public
SB_DIGEST = STATE / "secure-boot-key-digest.bin"   # what is burned into eFuse
DEV_PUB = FIRMWARE / "keys" / "ota-dev-DO-NOT-USE.pub.pem"
# Each board: its crate, chip, partition table and where the bootloader goes
# (0x0 on the ESP32-S3, 0x1000 on the ESP32-S2: either way it must end below
# the partition table at 0x8000). ESP-IDF adds sdkconfig.defaults.<chip> by
# itself, as in a normal build.
BOARDS = {
    "generic": {"crate": "asterism-esp32s3-generic", "chip": "esp32s3",
                "partitions": "partitions.csv", "boot": 0x0},
    "e290": {"crate": "asterism-e290", "chip": "esp32s3",
             "partitions": "partitions.csv", "boot": 0x0},
    "nanit": {"crate": "asterism-nanit", "chip": "esp32s3",
              "partitions": "partitions.csv", "boot": 0x0},
    "magtag": {"crate": "asterism-magtag", "chip": "esp32s2",
               "partitions": "partitions-4mb.csv", "boot": 0x1000},
}
CHIP_NAMES = {"esp32s3": "ESP32-S3", "esp32s2": "ESP32-S2"}
MODES = ("release", "development")
KEY_BLOCK = "BLOCK_KEY0"
# Secure Boot v2: the public key digest goes in the next key block, as
# digest slot 0. RSA-3072 is the only Secure Boot v2 scheme the S3 and S2
# support (ESP-IDF v5.5.5 soc_caps.h: SOC_SECURE_BOOT_V2_RSA, no _ECC).
SB_BLOCK = "BLOCK_KEY1"
SB_PURPOSE = "SECURE_BOOT_DIGEST0"
SB_SCHEME = "rsa3072"
# A signed bootloader is padded to a 4 KB sector and followed by a 4 KB
# signature sector; it must still end below the partition table.
SECTOR = 0x1000
PARTITION_TABLE = 0x8000

# What the hardened bootloader (first boot) and app burn, per chip and
# mode, from ESP-IDF v5.5.6's flash_encrypt.c and
# flash_encryption_secure_features.c (esp32s3/ and esp32s2/) with the
# settings in sdkconfig.hardened*. Names are espefuse's (ESP-IDF's
# HARD_DIS_JTAG is espefuse's DIS_PAD_JTAG on the S3; the S2 has no USB
# JTAG, and has DIS_BOOT_REMAP and DIS_LEGACY_SPI_BOOT where the S3 has
# DIS_DIRECT_BOOT). (name, value, who, what it means)
_COMMON = {
    "release": [
        ("SPI_BOOT_CRYPT_CNT", "7", "bootloader", "flash encryption on, for good (counter at its maximum)"),
        ("DIS_DOWNLOAD_MANUAL_ENCRYPT", "1", "bootloader", "USB download mode can no longer encrypt data for you"),
        ("DIS_DOWNLOAD_ICACHE", "1", "bootloader", "download mode cannot run code from flash"),
        ("DIS_DOWNLOAD_DCACHE", "1", "bootloader", "download mode cannot read flash through the cache"),
    ],
    "development": [
        ("SPI_BOOT_CRYPT_CNT", "1", "bootloader", "flash encryption on (can be turned off once later by burning more)"),
        ("DIS_DOWNLOAD_ICACHE", "1", "bootloader", "download mode cannot run code from flash"),
        ("DIS_DOWNLOAD_DCACHE", "1", "bootloader", "download mode cannot read flash through the cache"),
    ],
}
_CHIP = {
    "esp32s3": [
        ("DIS_PAD_JTAG", "1", "bootloader", "JTAG on the pins off for good"),
        ("DIS_USB_JTAG", "1", "bootloader", "JTAG over USB off for good (the USB serial console still works)"),
        ("DIS_DIRECT_BOOT", "1", "bootloader", "no booting code straight from flash past the bootloader"),
    ],
    "esp32s2": [
        ("HARD_DIS_JTAG", "1", "bootloader", "JTAG off for good"),
        ("DIS_BOOT_REMAP", "1", "bootloader", "no remapping boot to another flash address"),
        ("DIS_LEGACY_SPI_BOOT", "1", "bootloader", "no legacy SPI boot past the bootloader"),
    ],
}
_SECURE_DL = ("ENABLE_SECURITY_DOWNLOAD", "1", "app", "Secure Download Mode: flash can be written over USB, never read")


def burns(chip: str, mode: str) -> list[tuple[str, str, str, str]]:
    out = _COMMON[mode] + _CHIP[chip]
    return out + [_SECURE_DL] if mode == "release" else out


# Write protection the bootloader sets (release mode).
WRITE_PROTECT = {"release": ["SPI_BOOT_CRYPT_CNT", "DIS_ICACHE"], "development": []}

# What a Secure Boot v2 bootloader burns on its first boot, BEFORE it turns
# flash encryption on, from ESP-IDF v5.5.5's secure_boot_v2/secure_boot.c
# (check_and_generate_secure_boot_keys: the digest is already in BLOCK_KEY1,
# burned by `apply`, so it only write-protects it and revokes the unused
# digest slots) and esp32s3/ and esp32s2/secure_boot_secure_features.c, with
# CONFIG_SECURE_BOOT_ALLOW_JTAG, ..._ALLOW_UNUSED_DIGEST_SLOTS,
# ..._AGGRESSIVE_KEY_REVOKE and ..._V2_ALLOW_EFUSE_RD_DIS all off.
_SB_REVOKE = [
    ("SECURE_BOOT_KEY_REVOKE1", "1", "bootloader", "digest slot 1 revoked: no second Secure Boot key can ever be added"),
    ("SECURE_BOOT_KEY_REVOKE2", "1", "bootloader", "digest slot 2 revoked: no third key either"),
]
_SB_CHIP = {
    "esp32s3": [
        ("DIS_DIRECT_BOOT", "1", "bootloader", "no booting code straight from flash past the bootloader"),
    ],
    "esp32s2": [
        ("DIS_BOOT_REMAP", "1", "bootloader", "no remapping boot to another flash address"),
        ("DIS_LEGACY_SPI_BOOT", "1", "bootloader", "no legacy SPI boot past the bootloader"),
    ],
}
_SB_SECURE_DL = ("ENABLE_SECURITY_DOWNLOAD", "1", "bootloader",
                 "Secure Download Mode: flash can be written over USB, never read")
_SB_JTAG = {
    "esp32s3": [
        ("DIS_USB_JTAG", "1", "bootloader", "JTAG over USB off for good (the USB serial console still works)"),
        ("DIS_PAD_JTAG", "1", "bootloader", "JTAG on the pins off for good"),
        ("SOFT_DIS_JTAG", "7", "bootloader", "JTAG soft-disabled too (counter at its maximum)"),
    ],
    "esp32s2": [
        ("HARD_DIS_JTAG", "1", "bootloader", "JTAG off for good"),
        ("SOFT_DIS_JTAG", "1", "bootloader", "JTAG soft-disabled too"),
    ],
}
_SB_EN = ("SECURE_BOOT_EN", "1", "bootloader",
          "Secure Boot on, for good: the ROM runs only a bootloader signed with your key, and the "
          "bootloader only apps signed with it")


def sb_burns(chip: str, mode: str) -> list[tuple[str, str, str, str]]:
    """The Secure Boot stage of the first boot, in ESP-IDF's order (one
    batch: they are all burned together)."""
    out = _SB_REVOKE + _SB_CHIP[chip]
    if mode == "release":
        out = out + [_SB_SECURE_DL]
    return out + _SB_JTAG[chip] + [_SB_EN]


def fe_burns(chip: str, mode: str, secure_boot: bool) -> list[tuple[str, str, str, str]]:
    """The flash encryption stage (and, release mode, the app's Secure
    Download Mode), less what the Secure Boot stage already burned."""
    if not secure_boot:
        return burns(chip, mode)
    done = {name for name, *_ in sb_burns(chip, mode)}
    return [b for b in burns(chip, mode) if b[0] not in done]


def write_protect(mode: str, secure_boot: bool) -> list[tuple[str, str]]:
    """Write protection the first boot sets, in order: (eFuse, what it
    means). With Secure Boot, the flash encryption stage also write-protects
    RD_DIS once the flash encryption key is read-protected
    (flash_encryption_secure_features.c), so no key block can be made
    unreadable later (that would stop the ROM reading the digest)."""
    out = []
    if secure_boot:
        out.append(("RD_DIS", "no eFuse block can be read-protected from now on (the digest stays readable)"))
    for name in WRITE_PROTECT[mode]:
        out.append((name, {"SPI_BOOT_CRYPT_CNT": "flash encryption can never be turned off",
                           "DIS_ICACHE": "the cache-disable eFuses (and those sharing their bit) are fixed"}[name]))
    return out

# Options that make a build burn eFuses or need burned ones. A normal
# (published) build must have none of them.
FUSE_OPTIONS = [
    "CONFIG_SECURE_FLASH_ENC_ENABLED",
    "CONFIG_SECURE_BOOT",
    "CONFIG_SECURE_BOOT_V2_ENABLED",
    "CONFIG_SECURE_SIGNED_APPS_NO_SECURE_BOOT",
    "CONFIG_BOOTLOADER_APP_ANTI_ROLLBACK",
    "CONFIG_SECURE_DISABLE_ROM_DL_MODE",
    "CONFIG_SECURE_ENABLE_SECURE_ROM_DL_MODE",
    "CONFIG_NVS_ENCRYPTION",
    "CONFIG_EFUSE_VIRTUAL",
]

BANNER = """\
================================================================================
  IRREVERSIBLE. Hardening burns eFuses in the board's chip. They can never be
  cleared: not by reflashing, not by erasing, not by any tool. Do it only on a
  board you are prepared to lose, after reading docs/security.md.
================================================================================"""


class HardenError(Exception):
    pass


# --------------------------------------------------------------------------
# Tools
# --------------------------------------------------------------------------

def tool_python() -> str:
    """A Python with esptool (espefuse, espsecure) and ESP-IDF's NVS
    generator: this one, else embuild's in firmware/.embuild."""
    mods = ("esptool", "espefuse", "espsecure", "esp_idf_nvs_partition_gen")
    if all(importlib.util.find_spec(m) for m in mods):
        return sys.executable
    for py in sorted(FIRMWARE.glob(".embuild/espressif/python_env/idf*_env/bin/python")):
        ok = subprocess.run(
            [str(py), "-c", "import " + ", ".join(mods)], capture_output=True
        ).returncode == 0
        if ok:
            return str(py)
    raise HardenError(
        "esptool and ESP-IDF's NVS generator were not found: run `build-firmware` once "
        "(embuild installs them), or `pip install -r firmware/tools/requirements-provision.txt`"
    )


def espefuse(args: list[str], *, chip: str, virtual_file: Path | None = None,
             port: str | None = None) -> list[str]:
    """An espefuse command line. Exactly one of a virtual eFuse file or a
    port; a port is only ever used by `apply --execute`."""
    if (virtual_file is None) == (port is None):
        raise HardenError("internal: espefuse needs exactly one of a virtual file or a port")
    cmd = [tool_python(), "-m", "espefuse", "--chip", chip]
    if virtual_file is not None:
        cmd += ["--virt", "--path-efuse-file", str(virtual_file)]
    else:
        cmd += ["--port", str(port)]
    return cmd + args


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    print("  $ " + " ".join(shown(c) for c in cmd), flush=True)
    return subprocess.run(cmd, **kw)


def shown(arg: str) -> str:
    """Paths shortened for display; never key contents (none are on a
    command line)."""
    return arg.replace(str(REPO) + os.sep, "")


def partition_offsets(board: str) -> dict[str, tuple[int, int]]:
    """name -> (offset, size), computed like ESP-IDF's gen_esp32part."""

    def num(s: str) -> int:
        s = s.strip().upper()
        mult = 1
        if s.endswith("K"):
            mult, s = 1024, s[:-1]
        elif s.endswith("M"):
            mult, s = 1024 * 1024, s[:-1]
        return int(s, 0) * mult

    out: dict[str, tuple[int, int]] = {}
    offset = 0x9000
    for line in (FIRMWARE / BOARDS[board]["partitions"]).read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        name, ptype, _sub, off, size = [c.strip() for c in line.split(",")][:5]
        align = 0x10000 if ptype == "app" else 0x1000
        if off:
            offset = num(off)
        elif offset % align:
            offset += align - offset % align
        out[name] = (offset, num(size))
        offset += num(size)
    return out


def target_name(mode: str, secure_boot: bool) -> str:
    return f"hardened-{mode}" + ("-secureboot" if secure_boot else "")


def build_dir(board: str, mode: str, secure_boot: bool = False) -> Path:
    chip = BOARDS[board]["chip"]
    return FIRMWARE / "target" / target_name(mode, secure_boot) / f"xtensa-{chip}-espidf" / "release"


def images(board: str, mode: str, secure_boot: bool) -> dict[str, Path]:
    """The files `apply` flashes: the signed ones for a Secure Boot build."""
    out = build_dir(board, mode, secure_boot)
    crate = BOARDS[board]["crate"]
    if secure_boot:
        return {"bootloader": out / "bootloader-signed.bin", "app": out / f"{crate}-signed.bin",
                "partitions": out / "partitions.bin"}
    return {"bootloader": out / "bootloader.bin", "app": out / f"{crate}.bin", "partitions": out / "partitions.bin"}


def need_mode(args) -> str:
    if args.mode not in MODES:
        raise HardenError("choose --mode release or --mode development (see `harden plan`)")
    return args.mode


# --------------------------------------------------------------------------
# plan
# --------------------------------------------------------------------------

def cmd_plan(args) -> int:
    b = BOARDS[args.board]
    chip, chip_name = b["chip"], CHIP_NAMES[b["chip"]]
    parts = partition_offsets(args.board)
    modes = [args.mode] if args.mode in MODES else list(MODES)
    sb = args.secure_boot
    sbf = " --secure-boot" if sb else ""
    print(BANNER)
    print(
        f"\nBoard: {args.board} ({chip_name}){', with Secure Boot v2' if sb else ''}. This is a dry run: "
        "nothing is built, written or burned.\n"
        "\nWhat hardening does, in order (`harden apply --execute` runs steps 4 to 7):\n"
        f"\n 1. `harden keys`: generate on this computer, in {shown(str(STATE))}/:"
        "\n      flash-encryption-key.bin    (espsecure generate_flash_encryption_key, 256 bits; mode 600)"
        "\n      nvs-keys.bin                (ESP-IDF's NVS generator: the XTS keys for settings; mode 600)"
        "\n      secure-boot-signing-key.pem (espsecure generate_signing_key --version 2 --scheme rsa3072;"
        "\n                                   mode 600), with its public key and key digest beside it"
        "\n    Back them up offline. Anyone with the first two and the board can read its settings;"
        "\n    anyone with the signing key can sign firmware a Secure Boot board runs."
        "\n 2. Your own update signing key (asterism-ota-tool keygen). A hardened board takes"
        f"\n    updates only for '<board>-hardened{'-sb' if sb else ''}' builds signed with it; the public"
        "\n    development key is refused."
        f"\n 3. `harden build --mode M{sbf}`: the hardened firmware (sdkconfig.hardened +"
        f"\n    sdkconfig.hardened-M{' + sdkconfig.hardened-secureboot' if sb else ''}) in "
        f"firmware/target/{target_name('M', sb)}/."
    )
    if sb:
        print(
            "    The bootloader and app are signed there with secure-boot-signing-key.pem (espsecure"
            "\n    sign_data --version 2) and checked against secure-boot-public-key.pem."
        )
        if chip == "esp32s2":
            print(
                "    NOTE: on the ESP32-S2 the signed Secure Boot bootloader does not fit between 0x1000"
                "\n    and the partition table with this flash layout (docs/security.md); `harden build"
                "\n    --secure-boot` checks and refuses. The eFuse steps below are still simulated."
            )
    print(
        f" 4. Read-only checks of the board: chip ({chip_name}), MAC, and that flash encryption is"
        f"\n    off and {KEY_BLOCK} is empty{f', Secure Boot is off and {SB_BLOCK} is empty' if sb else ''} "
        "(esptool read_mac, espefuse summary)."
        + ("\n    And, on this computer, that the bootloader and app to be flashed verify with your"
           "\n    Secure Boot public key (espsecure verify_signature): a bootloader signed with another"
           "\n    key would never boot again." if sb else "")
        + "\n 5. Your typed confirmation, naming the board's MAC."
        + f"\n 6. BURN (irreversible): espefuse burn_key {KEY_BLOCK} flash-encryption-key.bin XTS_AES_128_KEY"
        "\n    (the key becomes unreadable and unchangeable; the chip can still boot plain"
        "\n    firmware until step 7's first boot)."
    )
    if sb:
        print(
            f"    BURN (irreversible): espefuse burn_key_digest {SB_BLOCK} secure-boot-public-key.pem {SB_PURPOSE}"
            f"\n    (the SHA-256 of your Secure Boot public key; {SB_BLOCK} and its purpose become"
            "\n    unchangeable but stay readable, as the ROM must read them; Secure Boot itself is"
            "\n    not on until step 7's first boot)."
        )
    print(
        f" 7. Flash, in plaintext, with esptool: the hardened bootloader ({b['boot']:#x}), partition table"
        f"\n    (0x8000), app (ota_0, {parts['ota_0'][0]:#x}), nvs_keys ({parts['nvs_keys'][0]:#x}),"
        f"\n    the settings from secrets.toml encrypted with nvs-keys.bin (nvs, {parts['nvs'][0]:#x}),"
        f"\n    and erase otadata ({parts['otadata'][0]:#x}). The board then restarts and its new"
        "\n    bootloader, on this FIRST BOOT, "
        + ("checks its own and the app's signature against the digest,\n    burns the Secure Boot eFuses, then "
           if sb else "")
        + "encrypts the flash in place with the burned key\n    (about a minute: do not unplug it) and burns "
        "the eFuses below."
    )
    for m in modes:
        if sb:
            print(f"\nFirst boot burns, --mode {m}, Secure Boot stage (one batch, in this order):")
            for name, value, who, what in sb_burns(chip, m):
                print(f"    {name} = {value:<3} ({who}) {what}")
            print(f"  then the flash encryption stage:")
        else:
            print(f"\nFirst boot burns, --mode {m}:")
        for name, value, who, what in fe_burns(chip, m, sb):
            print(f"    {name} = {value:<3} ({who}) {what}")
        for name, what in write_protect(m, sb):
            print(f"    write-protect {name} (bootloader) {what}")
    print(
        "\nrelease: protects a lost or stolen board's settings (flash cannot be read back over"
        "\n  USB; only images encrypted with your key boot). Updates then come over the network;"
        "\n  USB recovery needs your flash-encryption-key.bin (espsecure encrypt_flash_data)."
        "\ndevelopment: for trying it on a spare board. Not a protection: anyone with the board can"
        "\n  have the chip encrypt and run their own firmware, which can then read the settings."
    )
    if sb:
        print(
            "  With Secure Boot that firmware must also be signed with your Secure Boot key, or it"
            "\n  does not boot, in either mode. Secure Boot has no development mode: it is permanent."
            "\nSecure Boot: every bootloader and app this board ever runs, over USB or as an update,"
            "\n  must be signed with secure-boot-signing-key.pem. Updates are packaged with"
            "\n  `asterism-ota-tool sign ... --secure-boot-digest firmware/hardening.local/"
            "secure-boot-key-digest.bin`"
            "\n  (docs/updates.md). The bootloader itself cannot be updated over the network."
        )
    else:
        print("\nAdd --secure-boot for the plan with Secure Boot v2 (docs/security.md).")
    print(
        "\nAfter hardening, `provision` finds firmware/hardening.local/nvs-keys.bin and writes"
        "\nencrypted settings (plaintext writes over USB still work in Secure Download Mode)."
        f"\n\nNext: `harden simulate --mode M{sbf}` runs step 6 and the first-boot burns against a"
        f"\nvirtual eFuse file, and `harden apply --mode M{sbf} --port P` prints the exact commands."
    )
    return 0


# --------------------------------------------------------------------------
# keys
# --------------------------------------------------------------------------

def private_file(path: Path) -> None:
    os.chmod(path, 0o600)


def cmd_keys(args) -> int:
    STATE.mkdir(mode=0o700, exist_ok=True)
    os.chmod(STATE, 0o700)
    py = tool_python()
    if FE_KEY.exists():
        print(f"keep: {shown(str(FE_KEY))} exists (never overwritten)")
    else:
        r = run([py, "-m", "espsecure", "generate_flash_encryption_key", "--keylen", "256", str(FE_KEY)],
                capture_output=True, text=True)
        if r.returncode != 0 or not FE_KEY.exists():
            raise HardenError("espsecure could not generate the flash encryption key")
        private_file(FE_KEY)
        print(f"made: {shown(str(FE_KEY))} ({FE_KEY.stat().st_size} bytes, mode 600)")
    if NVS_KEY.exists():
        print(f"keep: {shown(str(NVS_KEY))} exists (never overwritten)")
    else:
        with tempfile.TemporaryDirectory(prefix="asterism-nvskey-") as tmp:
            r = run([py, "-m", "esp_idf_nvs_partition_gen", "generate-key", "--keyfile", "nvs-keys.bin",
                     "--outdir", tmp], capture_output=True, text=True)
            made = list(Path(tmp).rglob("nvs-keys.bin"))
            if r.returncode != 0 or not made:
                raise HardenError("ESP-IDF's NVS generator could not generate NVS keys")
            shutil.copyfile(made[0], NVS_KEY)
        private_file(NVS_KEY)
        print(f"made: {shown(str(NVS_KEY))} ({NVS_KEY.stat().st_size} bytes, mode 600)")
    if SB_KEY.exists():
        print(f"keep: {shown(str(SB_KEY))} exists (never overwritten)")
    else:
        # Made in a private temporary directory inside STATE (mode 700), then
        # moved: the key is never readable by others, even for a moment.
        with tempfile.TemporaryDirectory(prefix=".sbkey-", dir=STATE) as tmp:
            os.chmod(tmp, 0o700)
            made = Path(tmp) / "key.pem"
            r = run([py, "-m", "espsecure", "generate_signing_key", "--version", "2", "--scheme", SB_SCHEME,
                     str(made)], capture_output=True, text=True)
            if r.returncode != 0 or not made.exists():
                raise HardenError("espsecure could not generate the Secure Boot signing key")
            private_file(made)
            os.replace(made, SB_KEY)
        print(f"made: {shown(str(SB_KEY))} (RSA-3072, mode 600)")
    for path, cmd in (
        (SB_PUB, ["extract_public_key", "--version", "2", "--keyfile", str(SB_KEY), str(SB_PUB)]),
        (SB_DIGEST, ["digest_sbv2_public_key", "--keyfile", str(SB_KEY), "--output", str(SB_DIGEST)]),
    ):
        if path.exists():
            continue
        r = run([py, "-m", "espsecure", *cmd], capture_output=True, text=True)
        if r.returncode != 0 or not path.exists():
            raise HardenError(f"espsecure could not write {shown(str(path))}")
        os.chmod(path, 0o644)  # public
        print(f"made: {shown(str(path))} (public)")
    if SB_DIGEST.stat().st_size != 32:
        raise HardenError(f"{shown(str(SB_DIGEST))} is not a 32-byte key digest")
    print(f"Back up {shown(str(STATE))}/ offline. Do not commit it (firmware/hardening.local/ is gitignored).")
    return 0


# --------------------------------------------------------------------------
# build
# --------------------------------------------------------------------------

def cmd_build(args) -> int:
    mode = need_mode(args)
    sb = args.secure_boot
    pub = os.environ.get("ASTERISM_OTA_PUBKEY_FILE", "")
    if not pub:
        raise HardenError(
            "set ASTERISM_OTA_PUBKEY_FILE to your own update public key: a hardened board must "
            "not accept updates signed with the public development key (docs/updates.md)"
        )
    pub_path = Path(pub) if Path(pub).is_absolute() else REPO / pub
    if pub_path.read_bytes() == DEV_PUB.read_bytes():
        raise HardenError("ASTERISM_OTA_PUBKEY_FILE is the development key; use your own")
    if sb:
        for f in (SB_KEY, SB_PUB):
            if not f.exists():
                raise HardenError(f"{shown(str(f))} is missing: run `harden keys` first")
    b = BOARDS[args.board]
    crate, chip = b["crate"], b["chip"]
    overlays = ["sdkconfig.defaults", "sdkconfig.hardened", f"sdkconfig.hardened-{mode}"]
    if sb:
        overlays.append("sdkconfig.hardened-secureboot")
    defaults = ";".join(str(FIRMWARE / f) for f in overlays)
    env = dict(os.environ)
    env.update({
        "ESP_IDF_SDKCONFIG_DEFAULTS": defaults,
        "CARGO_TARGET_DIR": str(FIRMWARE / "target" / target_name(mode, sb)),
        "ASTERISM_HARDENED": "1",
        "ASTERISM_SECURE_BOOT": "1" if sb else "0",
        "ASTERISM_OTA_PUBKEY_FILE": str(pub_path),
        "MCU": chip,
        "ESP_IDF_SYS_ROOT_CRATE": crate,
    })
    if args.board == "magtag":
        # The bootloader half of its startup recorder, as in devenv.nix.
        env.update({
            "ESP_IDF_GLOB_MAGTAG_BASE": str(FIRMWARE / "asterism-magtag" / "idf"),
            "ESP_IDF_GLOB_MAGTAG_FILES": "bootloader_components/**/*.*",
        })
    print(f"harden build: {crate}, {mode} mode{', Secure Boot v2' if sb else ''} "
          "(building is safe: nothing touches a board)")
    cargo = ["cargo", "build", "--release", "-p", crate, "--target", f"xtensa-{chip}-espidf"]
    if args.features:
        cargo += ["--features", args.features]
    if run(cargo, cwd=FIRMWARE, env=env).returncode != 0:
        raise HardenError("the hardened build failed")
    out = build_dir(args.board, mode, sb)
    cmds = [["espflash", "partition-table", "-S", "--to-binary", "-o", str(out / "partitions.bin"),
             str(FIRMWARE / b["partitions"])]]
    if not sb:
        cmds.insert(0, ["espflash", "save-image", "-S", "--chip", chip, str(out / crate), str(out / f"{crate}.bin")])
    for cmd in cmds:
        if run(cmd, cwd=FIRMWARE, capture_output=True).returncode != 0:
            raise HardenError(f"{cmd[1]} failed")
    sdk = generated_sdkconfig(out)
    have = sdkconfig_values(sdk)
    want = ["CONFIG_SECURE_FLASH_ENC_ENABLED", "CONFIG_NVS_ENCRYPTION",
            f"CONFIG_SECURE_FLASH_ENCRYPTION_MODE_{mode.upper()}"]
    if sb:
        want += ["CONFIG_SECURE_BOOT", "CONFIG_SECURE_BOOT_V2_ENABLED", "CONFIG_SECURE_SIGNED_APPS_RSA_SCHEME",
                 "CONFIG_SECURE_SIGNED_ON_UPDATE"]
    missing = [k for k in want if have.get(k) != "y"]
    if missing:
        raise HardenError(f"the build's sdkconfig lacks {', '.join(missing)}")
    unsafe = [k for k in SB_INSECURE if have.get(k) == "y"]
    if unsafe:
        raise HardenError(f"the build's sdkconfig has {', '.join(unsafe)}, which weakens Secure Boot")
    if sb:
        if have.get("CONFIG_SECURE_BOOT_BUILD_SIGNED_BINARIES") == "y":
            raise HardenError("the build signs with a key named in its sdkconfig; harden signs itself")
        boot, app = sign_images(out, crate, chip, have)
        print(f"✓ hardened {mode} build with Secure Boot v2 in {shown(str(out))}: signed bootloader "
              f"{boot} bytes (of {PARTITION_TABLE - b['boot']}), signed app {app} bytes")
        return 0
    boot = (out / "bootloader.bin").stat().st_size
    room = PARTITION_TABLE - b["boot"]
    if boot > room:
        raise HardenError(f"the hardened bootloader is {boot} bytes; it must fit in {room} "
                          f"({b['boot']:#x} to the partition table at 0x8000)")
    print(f"✓ hardened {mode} build in {shown(str(out))} (bootloader {boot} bytes)")
    return 0


# Secure Boot options that would weaken it. `harden build --secure-boot`
# refuses a build with any of them.
SB_INSECURE = [
    "CONFIG_SECURE_BOOT_INSECURE",
    "CONFIG_SECURE_BOOT_ALLOW_JTAG",
    "CONFIG_SECURE_BOOT_ALLOW_UNUSED_DIGEST_SLOTS",
    "CONFIG_SECURE_BOOT_V2_ALLOW_EFUSE_RD_DIS",
    "CONFIG_SECURE_BOOT_ALLOW_SHORT_APP_PARTITION",
    "CONFIG_EFUSE_VIRTUAL",
]


def signed_size(unsigned: int) -> int:
    """The size of an image once `espsecure sign_data --version 2` has
    padded it to a sector and appended its signature sector."""
    return -(-unsigned // SECTOR) * SECTOR + SECTOR


def sign_images(out: Path, crate: str, chip: str, sdk: dict[str, str]) -> tuple[int, int]:
    """Makes the Secure Boot app image (padded like ESP-IDF's own build) and
    signs it and the bootloader with the owner's key; checks both verify
    with the public key, carry its digest, and fit. Returns the signed
    sizes."""
    py = tool_python()
    b = next(v for v in BOARDS.values() if v["crate"] == crate)
    room = PARTITION_TABLE - b["boot"]
    boot_in = out / "bootloader.bin"
    need = signed_size(boot_in.stat().st_size)
    if need > room:
        raise HardenError(
            f"the Secure Boot bootloader is {boot_in.stat().st_size} bytes, {need} signed; it must fit in "
            f"{room} ({b['boot']:#x} to the partition table at 0x8000). It does not fit this board "
            "with Secure Boot; nothing was signed")
    # The app as ESP-IDF builds it with Secure Boot v2 (esptool_py's
    # project_include.cmake): elf2image with the build's flash settings,
    # the ELF's SHA-256 in the app descriptor, and --secure-pad-v2, so the
    # signed part ends on a 64 KiB MMU page and everything the app maps is
    # covered by the signature.
    unsigned = out / f"{crate}-unsigned.bin"
    elf2image = [py, "-m", "esptool", "--chip", chip, "elf2image",
                 "--flash_mode", sdk["CONFIG_ESPTOOLPY_FLASHMODE"].strip('"'),
                 "--flash_freq", sdk["CONFIG_ESPTOOLPY_FLASHFREQ"].strip('"'),
                 "--flash_size", sdk["CONFIG_ESPTOOLPY_FLASHSIZE"].strip('"'),
                 "--elf-sha256-offset", "0xb0",
                 "--min-rev-full", sdk.get("CONFIG_ESP_REV_MIN_FULL", "0"),
                 "--max-rev-full", sdk.get("CONFIG_ESP_REV_MAX_FULL", "65535"),
                 "--secure-pad-v2", "-o", str(unsigned), str(out / crate)]
    if run(elf2image, capture_output=True, text=True).returncode != 0:
        raise HardenError("esptool elf2image failed")
    signed = {"bootloader": (boot_in, out / "bootloader-signed.bin"),
              "app": (unsigned, out / f"{crate}-signed.bin")}
    for what, (src, dst) in signed.items():
        r = run([py, "-m", "espsecure", "sign_data", "--version", "2", "--keyfile", str(SB_KEY),
                 "--output", str(dst), str(src)], capture_output=True, text=True)
        if r.returncode != 0 or not dst.exists():
            raise HardenError(f"espsecure could not sign the {what}")
        check_signed(dst, what)
    boot, app = signed["bootloader"][1].stat().st_size, signed["app"][1].stat().st_size
    if boot > room:
        raise HardenError(f"the signed bootloader is {boot} bytes; it must fit in {room}")
    if (app - SECTOR) % 0x10000:
        raise HardenError("the signed app's image does not end on a 64 KiB boundary")
    slot = partition_offsets(next(k for k, v in BOARDS.items() if v["crate"] == crate))["ota_0"][1]
    if app > slot:
        raise HardenError(f"the signed app is {app} bytes; the app slot holds {slot}")
    return boot, app


def sig_block_digest(signed: Path) -> bytes:
    """The SHA-256 of the public key in a signed image's first signature
    block (bytes 36 to 812 of the last sector): what the chip compares with
    the digest in eFuse."""
    import hashlib
    data = signed.read_bytes()
    block = data[-SECTOR:][:1216]
    if len(data) % SECTOR or block[0] != 0xE7:
        raise HardenError(f"{shown(str(signed))} has no Secure Boot v2 signature block")
    return hashlib.sha256(block[36:812]).digest()


def check_signed(signed: Path, what: str) -> None:
    """espsecure's own check of a signature with the owner's public key,
    and that the block carries the digest `apply` burns."""
    r = run([tool_python(), "-m", "espsecure", "verify_signature", "--version", "2", "--keyfile", str(SB_PUB),
             str(signed)], capture_output=True, text=True)
    if r.returncode != 0:
        raise HardenError(f"the {what} ({shown(str(signed))}) does not verify with {shown(str(SB_PUB))}")
    if SB_DIGEST.exists() and sig_block_digest(signed) != SB_DIGEST.read_bytes():
        raise HardenError(f"the {what} is signed with a key whose digest is not {shown(str(SB_DIGEST))}")


def generated_sdkconfig(out: Path) -> Path:
    # Build script output: build/<crate>-<hash>/out with Xtensa Rust 1.97,
    # build/<crate>/<hash>/out with 1.100.
    found = [*out.glob("build/esp-idf-sys-*/out/sdkconfig"), *out.glob("build/esp-idf-sys/*/out/sdkconfig")]
    found.sort(key=lambda p: p.stat().st_mtime)
    if not found:
        raise HardenError(f"no generated sdkconfig under {out}")
    return found[-1]


def sdkconfig_values(path: Path) -> dict[str, str]:
    vals = {}
    for line in path.read_text().splitlines():
        m = re.match(r"^(CONFIG_[A-Z0-9_]+)=(.*)$", line)
        if m:
            vals[m.group(1)] = m.group(2)
    return vals


def cmd_check_build(args) -> int:
    out = Path(args.dir)
    sdk = generated_sdkconfig(out)
    vals = sdkconfig_values(sdk)
    bad = [k for k in FUSE_OPTIONS if vals.get(k) == "y"]
    if bad:
        print(f"no-fuse check: FAILED: {', '.join(bad)} in {shown(str(sdk))}. A normal build must "
              "never burn eFuses; hardening is `harden build` only.", file=sys.stderr)
        return 1
    print("no-fuse check: passed (no flash encryption, Secure Boot, anti-rollback, ROM download "
          "mode or NVS encryption options in this build)")
    return 0


# --------------------------------------------------------------------------
# simulate (virtual eFuses only)
# --------------------------------------------------------------------------

def fields(summary_json: Path, chip: str) -> dict:
    d = json.loads(summary_json.read_text())
    keep = ["SPI_BOOT_CRYPT_CNT", "KEY_PURPOSE_0", "BLOCK_KEY0", "KEY_PURPOSE_1", "BLOCK_KEY1", "RD_DIS",
            "SECURE_BOOT_KEY_REVOKE0", "DIS_ICACHE"]
    for mode in MODES:
        keep += [b[0] for b in burns(chip, mode) + sb_burns(chip, mode)]
    return {k: (d[k]["value"], d[k]["readable"], d[k]["writeable"]) for k in dict.fromkeys(keep) if k in d}


def sim_steps(chip: str, mode: str, secure_boot: bool, fe_key: Path, sb_pub: Path | None) -> list[tuple[list[str], str]]:
    """Every eFuse step of hardening, in order, as espefuse arguments:
    what `apply --execute` burns, then what the first boot burns."""
    steps = [(["--do-not-confirm", "burn_key", KEY_BLOCK, str(fe_key), "XTS_AES_128_KEY"],
              "step 6: what `apply --execute` burns (flash encryption key)")]
    if secure_boot:
        steps.append((["--do-not-confirm", "burn_key_digest", SB_BLOCK, str(sb_pub), SB_PURPOSE],
                      "step 6: what `apply --execute` burns (Secure Boot key digest)"))
        burn = [x for name, value, *_ in sb_burns(chip, mode) for x in (name, value)]
        steps.append((["--do-not-confirm", "burn_efuse", *burn], "first boot: the Secure Boot stage"))
    burn = [x for name, value, *_ in fe_burns(chip, mode, secure_boot) for x in (name, value)]
    steps.append((["--do-not-confirm", "burn_efuse", *burn],
                  "first boot: what the bootloader (flash encryption stage) and app burn"))
    wp = [name for name, _ in write_protect(mode, secure_boot)]
    if wp:
        steps.append((["--do-not-confirm", "write_protect_efuse", *wp], "first boot: write protection"))
    return steps


def expected_after(chip: str, mode: str, secure_boot: bool) -> dict[str, object]:
    """eFuse values the simulation must end with (espefuse's summary)."""
    want: dict[str, object] = {"KEY_PURPOSE_0": "XTS_AES_128_KEY"}
    for name, value, *_ in fe_burns(chip, mode, secure_boot) + (sb_burns(chip, mode) if secure_boot else []):
        want[name] = value
    # espefuse names the counter's state, not its value: an odd number of
    # bits (1 or 7) is "Enable". Release mode's 7 shows as write protection.
    want["SPI_BOOT_CRYPT_CNT"] = "Enable"
    if secure_boot:
        want.update({"KEY_PURPOSE_1": SB_PURPOSE, "SECURE_BOOT_KEY_REVOKE0": False})
    else:
        want.update({"KEY_PURPOSE_1": "USER", "SECURE_BOOT_EN": False})
    return want


def block_bytes(value: object) -> bytes:
    """A key block's bytes from espefuse's summary ("56 86 4b ...")."""
    try:
        return bytes.fromhex(str(value).replace(" ", "").replace("0x", ""))
    except ValueError:
        return b""


def same(have: object, want: object) -> bool:
    """espefuse's summary gives bools for 1-bit fields, numbers or names
    for others; compare loosely."""
    if isinstance(want, bool):
        return have is want or have == int(want)
    if isinstance(have, bool):
        return have == (str(want) not in ("0", ""))
    if isinstance(have, int):
        return have == int(str(want), 0)
    return str(have) == str(want) or str(have).startswith(str(want) + " ")


def cmd_simulate(args) -> int:
    if getattr(args, "upgrade", False):
        return cmd_simulate_upgrade(args)
    mode = need_mode(args)
    chip = BOARDS[args.board]["chip"]
    sb = args.secure_boot
    py = tool_python()
    print(f"harden simulate --mode {mode} --board {args.board}{' --secure-boot' if sb else ''} "
          f"({CHIP_NAMES[chip]}): VIRTUAL eFuses in a temporary file; no board is contacted.")
    with tempfile.TemporaryDirectory(prefix="asterism-virt-efuse-") as tmp:
        t = Path(tmp)
        efuse = t / "efuse.bin"
        key = t / "throwaway-key.bin"  # never the real key
        key.write_bytes(os.urandom(32))
        sb_pub = None
        if sb:
            # A throwaway Secure Boot key, never the real one: it signs a
            # stand-in image, so the digest burned can be checked against
            # what the ROM reads from a signature block.
            sb_key, sb_pub = t / "throwaway-sb.pem", t / "throwaway-sb.pub.pem"
            for a in (["generate_signing_key", "--version", "2", "--scheme", SB_SCHEME, str(sb_key)],
                      ["extract_public_key", "--version", "2", "--keyfile", str(sb_key), str(sb_pub)]):
                if run([py, "-m", "espsecure", *a], capture_output=True, text=True).returncode != 0:
                    raise HardenError("espsecure failed making the throwaway Secure Boot key")
            (t / "stand-in.bin").write_bytes(os.urandom(SECTOR * 3))
            if run([py, "-m", "espsecure", "sign_data", "--version", "2", "--keyfile", str(sb_key),
                    "--output", str(t / "stand-in-signed.bin"), str(t / "stand-in.bin")],
                   capture_output=True, text=True).returncode != 0:
                raise HardenError("espsecure could not sign the stand-in image")
        steps = [(["summary", "--format", "json", "--file", str(t / "before.json")], "read the blank eFuses")]
        steps += sim_steps(chip, mode, sb, key, sb_pub)
        steps.append((["summary", "--format", "json", "--file", str(t / "after.json")], "read the result"))
        for a, what in steps:
            print(f"\n- {what}")
            cmd = espefuse(a, chip=chip, virtual_file=efuse)
            assert "--virt" in cmd and "--port" not in cmd
            r = run(cmd, capture_output=True, text=True)
            if r.returncode != 0:
                tail = (r.stdout + r.stderr).strip().splitlines()[-3:]
                raise HardenError("virtual espefuse failed: " + " / ".join(tail))
        before, after = fields(t / "before.json", chip), fields(t / "after.json", chip)
        print("\nVirtual eFuses, before -> after (value, readable, writeable):")
        for k in after:
            if before.get(k) != after[k]:
                b = before.get(k)
                bv = "?" if b is None else b[0]
                print(f"  {k}: {bv} -> {after[k][0]}  (readable {after[k][1]}, writeable {after[k][2]})")
        problems = []
        key_after = after.get("BLOCK_KEY0")
        if not key_after or key_after[1]:
            problems.append("the flash encryption key block is still readable after burn_key")
        for name, value in expected_after(chip, mode, sb).items():
            if name not in after:
                problems.append(f"{name} is not in espefuse's summary")
            elif not same(after[name][0], value):
                problems.append(f"{name} is {after[name][0]!r}, expected {value!r}")
        for name, _ in write_protect(mode, sb):
            if after.get(name, (None, None, True))[2]:
                problems.append(f"{name} is still writeable")
        if sb:
            blk = after.get("BLOCK_KEY1")
            digest = sig_block_digest(t / "stand-in-signed.bin")
            if not blk or not blk[1]:
                problems.append(f"{SB_BLOCK} is not readable (the ROM must read the digest)")
            elif blk[2]:
                problems.append(f"{SB_BLOCK} is still writeable")
            elif block_bytes(blk[0]) != digest:
                problems.append(f"{SB_BLOCK} does not hold the digest of the key the stand-in was signed with")
            if not after.get("KEY_PURPOSE_1") or after["KEY_PURPOSE_1"][2]:
                problems.append("KEY_PURPOSE_1 is still writeable")
        if problems:
            raise HardenError("simulation check failed: " + "; ".join(problems))
    print(f"\n✓ simulation passed: every eFuse name and value is valid for the {CHIP_NAMES[chip]} in this "
          "esptool, the summary ends as the plan says, and the key block ends read-protected"
          + (f"; {SB_BLOCK} holds the digest of the key a signed image carries, readable and "
             "write-protected, with digest slots 1 and 2 revoked" if sb else "")
          + ". A simulation does not show the real bootloader's behaviour: see docs/security.md for "
          "what is unverified.")
    return 0


# --------------------------------------------------------------------------
# upgrade: development mode to release mode with Secure Boot
# --------------------------------------------------------------------------
#
# A board hardened in development mode already has encrypted flash. Its
# bootloader's flash encryption stage never runs again (ESP-IDF v5.5.5
# esp_flash_encrypt_check_and_update returns at once when SPI_BOOT_CRYPT_CNT
# is odd), so nothing would burn release mode's flash encryption eFuses:
# `upgrade --execute` burns them itself, after writing the signed images
# (encrypted on the chip, while download mode still can) and the Secure Boot
# key digest, and before the restart. The first boot then runs only the
# Secure Boot stage (secure_boot.c, esp32s3/secure_boot_secure_features.c),
# which also write-protects RD_DIS at once because flash encryption is on.
#
# Left out on purpose: write protection of SPI_BOOT_CRYPT_CNT (on the S3 its
# bit also protects SECURE_BOOT_EN, which the first boot still has to burn;
# the counter at its maximum, 7, cannot change anyway, and ESP-IDF counts that
# as release mode) and of DIS_ICACHE (its bit covers eFuses the Secure Boot
# stage burns; once Secure Download Mode is on, no tool can burn it later).


def upgrade_burns(chip: str) -> list[tuple[str, str, str, str]]:
    """What `upgrade --execute` burns besides the Secure Boot key digest:
    release mode's flash encryption eFuses that development mode left
    unburned, less what the Secure Boot stage burns (Secure Download Mode)."""
    dev = {name: value for name, value, *_ in burns(chip, "development")}
    sb = {name for name, *_ in sb_burns(chip, "release")}
    return [(name, value, "upgrade", what) for name, value, _who, what in burns(chip, "release")
            if dev.get(name) != value and name not in sb]


def upgrade_first_boot(chip: str) -> list[tuple[str, str, str, str]]:
    """The Secure Boot stage of an upgraded board's first boot, less what
    development mode already burned (ESP-IDF skips a bit that is set)."""
    dev = {(name, value) for name, value, *_ in burns(chip, "development")}
    return [b for b in sb_burns(chip, "release") if (b[0], b[1]) not in dev]


# The first word of an ESP32-S3 image header and its chip id (esp_app_format.h).
IMAGE_MAGIC = 0xE9
CHIP_IDS = {"esp32s3": 9}


def check_board_key(decrypted: Path, chip: str) -> None:
    """The board's bootloader, read raw and decrypted with flash-encryption-key.bin,
    must be an image for this chip: else that file is not the board's key, and
    the board could never be recovered over USB once in release mode."""
    head = decrypted.read_bytes()[:16]
    if len(head) < 16 or head[0] != IMAGE_MAGIC or int.from_bytes(head[12:14], "little") != CHIP_IDS[chip]:
        raise HardenError(f"{shown(str(FE_KEY))} does not decrypt this board's bootloader: it is not the key "
                          "burned into this board; stopping (nothing was written or burned)")


def upgrade_sim(chip: str, fe_key: Path, sb_pub: Path) -> list[tuple[list[str], str]]:
    """Every eFuse step of an upgrade, from a blank chip: development-mode
    hardening, then what `upgrade --execute` burns, then the first boot."""
    dev = [x for name, value, *_ in burns(chip, "development") for x in (name, value)]
    up = [x for name, value, *_ in upgrade_burns(chip) for x in (name, value)]
    boot = [x for name, value, *_ in upgrade_first_boot(chip) for x in (name, value)]
    return [
        (["--do-not-confirm", "burn_key", KEY_BLOCK, str(fe_key), "XTS_AES_128_KEY"],
         "the board as development-mode hardening left it: the key"),
        (["--do-not-confirm", "burn_efuse", *dev], "the board as development-mode hardening left it: its first boot"),
        (["--do-not-confirm", "burn_key_digest", SB_BLOCK, str(sb_pub), SB_PURPOSE],
         "what `upgrade --execute` burns: the Secure Boot key digest"),
        (["--do-not-confirm", "burn_efuse", *up], "what `upgrade --execute` burns: release mode's flash encryption eFuses"),
        (["--do-not-confirm", "burn_efuse", *boot], "first boot: the Secure Boot stage"),
        (["--do-not-confirm", "write_protect_efuse", "RD_DIS"], "first boot: the Secure Boot stage's write protection"),
    ]


def cmd_simulate_upgrade(args) -> int:
    chip = BOARDS[args.board]["chip"]
    if args.mode != "release" or not args.secure_boot or chip not in CHIP_IDS:
        raise HardenError("simulate --upgrade is for --mode release --secure-boot on an ESP32-S3 board")
    py = tool_python()
    print(f"harden simulate --upgrade --board {args.board} ({CHIP_NAMES[chip]}): VIRTUAL eFuses in a temporary "
          "file; no board is contacted.")
    with tempfile.TemporaryDirectory(prefix="asterism-virt-efuse-") as tmp:
        t = Path(tmp)
        efuse = t / "efuse.bin"
        key = t / "throwaway-key.bin"
        key.write_bytes(os.urandom(32))
        sb_key, sb_pub = t / "throwaway-sb.pem", t / "throwaway-sb.pub.pem"
        for a in (["generate_signing_key", "--version", "2", "--scheme", SB_SCHEME, str(sb_key)],
                  ["extract_public_key", "--version", "2", "--keyfile", str(sb_key), str(sb_pub)]):
            if run([py, "-m", "espsecure", *a], capture_output=True, text=True).returncode != 0:
                raise HardenError("espsecure failed making the throwaway Secure Boot key")
        (t / "stand-in.bin").write_bytes(os.urandom(SECTOR * 3))
        if run([py, "-m", "espsecure", "sign_data", "--version", "2", "--keyfile", str(sb_key),
                "--output", str(t / "stand-in-signed.bin"), str(t / "stand-in.bin")],
               capture_output=True, text=True).returncode != 0:
            raise HardenError("espsecure could not sign the stand-in image")
        steps = [(["summary", "--format", "json", "--file", str(t / "before.json")], "read the blank eFuses")]
        dev_end = len(steps) + 2
        steps += upgrade_sim(chip, key, sb_pub)
        steps.insert(dev_end, (["summary", "--format", "json", "--file", str(t / "dev.json")],
                                   "read the development-mode board"))
        steps.append((["summary", "--format", "json", "--file", str(t / "after.json")], "read the result"))
        for a, what in steps:
            print(f"\n- {what}")
            cmd = espefuse(a, chip=chip, virtual_file=efuse)
            assert "--virt" in cmd and "--port" not in cmd
            r = run(cmd, capture_output=True, text=True)
            if r.returncode != 0:
                tail = (r.stdout + r.stderr).strip().splitlines()[-3:]
                raise HardenError("virtual espefuse failed: " + " / ".join(tail))
        dev, after = fields(t / "dev.json", chip), fields(t / "after.json", chip)
        print("\nVirtual eFuses, development mode -> upgraded (value, readable, writeable):")
        for k in after:
            if dev.get(k) != after[k]:
                b = dev.get(k)
                print(f"  {k}: {'?' if b is None else b[0]} -> {after[k][0]}  "
                      f"(readable {after[k][1]}, writeable {after[k][2]})")
        problems = []
        want: dict[str, object] = {"KEY_PURPOSE_0": "XTS_AES_128_KEY", "KEY_PURPOSE_1": SB_PURPOSE,
                                   "SPI_BOOT_CRYPT_CNT": "Enable", "SECURE_BOOT_KEY_REVOKE0": False}
        for name, value, *_ in burns(chip, "release") + sb_burns(chip, "release"):
            if name != "SPI_BOOT_CRYPT_CNT":
                want[name] = value
        for name, value in want.items():
            if name not in after:
                problems.append(f"{name} is not in espefuse's summary")
            elif not same(after[name][0], value):
                problems.append(f"{name} is {after[name][0]!r}, expected {value!r}")
        # espefuse names the counter's state ("Enable" for 1 and for 7);
        # its raw value tells development mode (1) from release mode (7).
        crypt = [json.loads((t / f).read_text())["SPI_BOOT_CRYPT_CNT"]["raw_value"] for f in ("dev.json", "after.json")]
        if [int(str(c), 0) for c in crypt] != [1, 7]:
            problems.append(f"SPI_BOOT_CRYPT_CNT went {crypt[0]} -> {crypt[1]}, expected 0x1 -> 0x7")
        if not after.get("BLOCK_KEY0") or after["BLOCK_KEY0"][1]:
            problems.append("the flash encryption key block is readable")
        if after.get("RD_DIS", (None, None, True))[2]:
            problems.append("RD_DIS is still writeable")
        blk = after.get("BLOCK_KEY1")
        if not blk or not blk[1]:
            problems.append(f"{SB_BLOCK} is not readable (the ROM must read the digest)")
        elif blk[2]:
            problems.append(f"{SB_BLOCK} is still writeable")
        elif block_bytes(blk[0]) != sig_block_digest(t / "stand-in-signed.bin"):
            problems.append(f"{SB_BLOCK} does not hold the digest of the key the stand-in was signed with")
        if problems:
            raise HardenError("simulation check failed: " + "; ".join(problems))
    print(f"\n✓ upgrade simulation passed: from development mode, every eFuse name and value is valid for the "
          f"{CHIP_NAMES[chip]} in this esptool, nothing the first boot burns is write-protected by then, and the "
          "board ends with release mode's flash encryption eFuses (SPI_BOOT_CRYPT_CNT 0x1 -> 0x7), Secure "
          "Download Mode and Secure Boot, "
          f"{SB_BLOCK} holding the digest a signed image carries. A simulation does not show the real "
          "bootloader's behaviour.")
    return 0


def cmd_upgrade(args) -> int:
    if args.mode != "release" or not args.secure_boot:
        raise HardenError("upgrade takes a board hardened in development mode to --mode release --secure-boot, "
                          "and only that")
    if not args.port:
        raise HardenError("--port is required (the board to upgrade)")
    b = BOARDS[args.board]
    chip = b["chip"]
    if chip not in CHIP_IDS:
        raise HardenError("upgrade is for ESP32-S3 boards (the MagTag's bootloader has no room for Secure Boot)")
    img = images(args.board, "release", True)
    parts = partition_offsets(args.board)
    py = tool_python()
    esptool = [py, "-m", "esptool", "--chip", chip, "--port", args.port]
    nvs_img, raw, plain = "<temporary>/nvs-encrypted.bin", "<temporary>/bootloader-raw.bin", \
        "<temporary>/bootloader-decrypted.bin"
    read_only = [
        esptool + ["read_mac"],
        espefuse(["summary", "--format", "json", "--file", "<temporary>/efuse.json"], chip=chip, port=args.port),
        esptool + ["read_flash", hex(b["boot"]), hex(SECTOR), raw],
    ]
    key_check = [py, "-m", "espsecure", "decrypt_flash_data", "--aes_xts", "--keyfile", str(FE_KEY),
                 "--address", hex(b["boot"]), "--output", plain, raw]
    secrets = ["--secrets", args.secrets] if args.secrets else []
    provision = [sys.executable, str(FIRMWARE / "tools" / "provision.py"), *secrets, "--nvs-key", str(NVS_KEY),
                 "--no-flash", "--out", nvs_img]
    # otadata blanked by writing 0xFF: esptool refuses to erase flash on a
    # board with security features on, but writes plaintext. The settings
    # partition as is (NVS encryption is its own); the rest encrypted by the
    # chip with its own key, headers exactly as built.
    blank = "<temporary>/otadata-blank.bin"
    flash = esptool + [
        "write_flash", "--flash_mode", "keep", "--flash_freq", "keep", "--flash_size", "keep",
        hex(parts["nvs"][0]), nvs_img,
        hex(parts["otadata"][0]), blank,
        "--encrypt-files",
        hex(b["boot"]), str(img["bootloader"]),
        hex(PARTITION_TABLE), str(img["partitions"]),
        hex(parts["ota_0"][0]), str(img["app"]),
        hex(parts["nvs_keys"][0]), str(NVS_KEY),
    ]
    burn_sb = espefuse(["--do-not-confirm", "burn_key_digest", SB_BLOCK, str(SB_PUB), SB_PURPOSE],
                       chip=chip, port=args.port)
    burn_release = espefuse(["--do-not-confirm", "burn_efuse",
                             *[x for name, value, *_ in upgrade_burns(chip) for x in (name, value)]],
                            chip=chip, port=args.port)
    print(BANNER)
    print(f"\nharden upgrade --mode release --secure-boot --board {args.board} --port {args.port}")
    print("\nOn this computer first: the signed bootloader and app verify with your Secure Boot public key:")
    for what in ("bootloader", "app"):
        print(f"  $ {shown(py)} -m espsecure verify_signature --version 2 --keyfile {shown(str(SB_PUB))} "
              f"{shown(str(img[what]))}")
    print("\nRead-only checks (flash encryption on in development mode, Secure Boot off), and the raw "
          "bootloader decrypted with your key file, which must give an image for this chip:")
    for c in read_only + [key_check]:
        print("  $ " + " ".join(shown(x) for x in c))
    print(f"\nEncrypted settings and otadata blanked (0xFF, {parts['otadata'][1]} bytes), then the signed images, "
          "encrypted by the chip:")
    for c in (provision, flash):
        print("  $ " + " ".join(shown(x) for x in c))
    print("\nIRREVERSIBLE eFuse burns:")
    for c in (burn_sb, burn_release):
        print("  $ " + " ".join(shown(x) for x in c))
    print("\nThen the first boot burns, Secure Boot stage: "
          + ", ".join(f"{n}={v}" for n, v, *_ in upgrade_first_boot(chip)) + ", and write-protects RD_DIS")
    if not args.execute:
        print("\nDRY RUN: nothing was run. Add --execute to do it (you will be asked to confirm).")
        return 0

    # ---- from here on, a real board ----
    for f in [FE_KEY, NVS_KEY, SB_PUB, SB_DIGEST, img["bootloader"], img["partitions"], img["app"]]:
        if not f.exists():
            raise HardenError(f"{shown(str(f))} is missing: run `harden keys --secure-boot` and "
                              "`harden build --mode release --secure-boot` first")
    for what in ("bootloader", "app"):
        check_signed(img[what], what)
    if subprocess.run([sys.executable, str(FIRMWARE / "tools" / "provision.py"), *secrets, "--check"]).returncode != 0:
        raise HardenError(f"provision --check failed: fix {args.secrets or 'firmware/secrets.toml'} first")
    with tempfile.TemporaryDirectory(prefix="asterism-harden-") as tmp:
        os.chmod(tmp, 0o700)
        t = Path(tmp)

        def real(cmd: list[str]) -> list[str]:
            return [str(t / Path(x).name) if x.startswith("<temporary>/") else x for x in cmd]

        r = run(esptool + ["read_mac"], capture_output=True, text=True)
        m = re.search(r"MAC:\s*([0-9a-f:]{17})", r.stdout)
        if r.returncode != 0 or not m or CHIP_NAMES[chip] not in r.stdout:
            raise HardenError(f"could not read an {CHIP_NAMES[chip]}'s MAC on that port")
        mac = m.group(1)
        if run(real(read_only[1]), capture_output=True).returncode != 0:
            raise HardenError("could not read the board's eFuses")
        ef = json.loads((t / "efuse.json").read_text())

        def val(name: str) -> object:
            return ef[name]["value"]

        if str(val("SPI_BOOT_CRYPT_CNT")) != "Enable":
            raise HardenError("flash encryption is not on: this board needs `harden apply`, not `upgrade`")
        if int(str(ef["SPI_BOOT_CRYPT_CNT"]["raw_value"]), 0) != 1:
            raise HardenError(f"SPI_BOOT_CRYPT_CNT is {ef['SPI_BOOT_CRYPT_CNT']['raw_value']}, not 0x1 (development "
                              "mode as `harden apply` leaves it); stopping")
        if not ef["SPI_BOOT_CRYPT_CNT"]["writeable"] or val("DIS_DOWNLOAD_MANUAL_ENCRYPT") not in (False, 0):
            raise HardenError("this board is already in release mode (download mode cannot encrypt); stopping")
        if str(val("KEY_PURPOSE_0")) != "XTS_AES_128_KEY":
            raise HardenError(f"{KEY_BLOCK} does not hold an XTS-AES-128 key; stopping")
        if val("SECURE_BOOT_EN") not in (False, 0) or val("ENABLE_SECURITY_DOWNLOAD") not in (False, 0):
            raise HardenError("Secure Boot or Secure Download Mode is already on; stopping")
        if val("SECURE_BOOT_KEY_REVOKE0") not in (False, 0):
            raise HardenError("Secure Boot digest slot 0 is revoked; stopping")
        sb_purpose = str(val("KEY_PURPOSE_1"))
        sb_done = sb_purpose == SB_PURPOSE
        if not sb_done and sb_purpose != "USER":
            raise HardenError(f"{SB_BLOCK} is already used ({sb_purpose}); stopping")
        if sb_done and block_bytes(val("BLOCK_KEY1")) != SB_DIGEST.read_bytes():
            raise HardenError(f"{SB_BLOCK} holds another Secure Boot key's digest; stopping")
        if run(real(read_only[2]), capture_output=True, text=True).returncode != 0:
            raise HardenError("could not read the board's bootloader")
        if run(real(key_check), capture_output=True, text=True).returncode != 0:
            raise HardenError("espsecure could not decrypt the bootloader read from the board")
        check_board_key(t / Path(plain).name, chip)
        print(f"\nBoard {mac}: flash encryption on, development mode; {shown(str(FE_KEY))} is its key; "
              f"Secure Boot off; {SB_BLOCK} " + ("already holds your key's digest" if sb_done else "is free"))
        print(BANNER)
        phrase = f"UPGRADE {mac}"
        typed = input(f'Type "{phrase}" to write and burn eFuses on this board, anything else to stop: ').strip()
        if typed != phrase:
            print("harden: stopped; nothing was burned or written")
            return 1
        if run(real(provision)).returncode != 0:
            raise HardenError("could not build the encrypted settings (nothing was written)")
        (t / Path(blank).name).write_bytes(b"\xff" * parts["otadata"][1])
        if run(real(flash)).returncode != 0:
            raise HardenError("flashing failed (nothing was burned; re-run `harden upgrade --execute`)")
        if not sb_done and run(burn_sb).returncode != 0:
            raise HardenError("burn_key_digest failed (the images are written); check `espefuse summary` before "
                              "trying again")
        if run(burn_release).returncode != 0:
            raise HardenError("burning the release-mode eFuses failed (the images and the Secure Boot digest are "
                              "written); check `espefuse summary` before trying again, and do not restart the "
                              "board until they are burned")
    espflash = shutil.which("espflash")
    if espflash:
        run([espflash, "reset", "--port", args.port])
    print(
        "\nDone. " + ("The board is restarting" if espflash else "Unplug the board and plug it back in")
        + ": its first boot enables Secure Boot and Secure Download Mode."
        "\nDO NOT UNPLUG IT for two minutes after that. Watch with `monitor`; expect 'enabling secure boot v2',"
        "\n'Secure boot permanently enabled', then 'Flash encryption mode is RELEASE' from the app."
    )
    return 0


# --------------------------------------------------------------------------
# apply (dry run unless --execute)
# --------------------------------------------------------------------------

def cmd_apply(args) -> int:
    mode = need_mode(args)
    sb = args.secure_boot
    if not args.port:
        raise HardenError("--port is required (the board to harden)")
    b = BOARDS[args.board]
    crate, chip = b["crate"], b["chip"]
    img = images(args.board, mode, sb)
    parts = partition_offsets(args.board)
    py = tool_python()
    esptool = [py, "-m", "esptool", "--chip", chip, "--port", args.port]
    nvs_img = "<temporary>/nvs-encrypted.bin"
    read_only = [
        esptool + ["read_mac"],
        espefuse(["summary", "--format", "json", "--file", "<temporary>/efuse.json"], chip=chip, port=args.port),
    ]
    burn = espefuse(["--do-not-confirm", "burn_key", KEY_BLOCK, str(FE_KEY), "XTS_AES_128_KEY"],
                    chip=chip, port=args.port)
    # The public key only: espefuse never sees the Secure Boot private key.
    burn_sb = espefuse(["--do-not-confirm", "burn_key_digest", SB_BLOCK, str(SB_PUB), SB_PURPOSE],
                       chip=chip, port=args.port)
    secrets = ["--secrets", args.secrets] if args.secrets else []
    provision = [sys.executable, str(FIRMWARE / "tools" / "provision.py"), *secrets, "--nvs-key", str(NVS_KEY),
                 "--no-flash", "--out", nvs_img]
    erase = esptool + ["erase_region", hex(parts["otadata"][0]), hex(parts["otadata"][1])]
    # Headers exactly as built: a Secure Boot signature covers them.
    flash = esptool + [
        "write_flash", "--flash_mode", "keep", "--flash_freq", "keep", "--flash_size", "keep",
        hex(b["boot"]), str(img["bootloader"]),
        "0x8000", str(img["partitions"]),
        hex(parts["ota_0"][0]), str(img["app"]),
        hex(parts["nvs_keys"][0]), str(NVS_KEY),
        hex(parts["nvs"][0]), nvs_img,
    ]
    print(BANNER)
    print(f"\nharden apply --mode {mode} --board {args.board}{' --secure-boot' if sb else ''} --port {args.port}")
    if sb:
        print("\nOn this computer first: the signed bootloader and app verify with your Secure Boot public key:")
        for what in ("bootloader", "app"):
            print(f"  $ {shown(py)} -m espsecure verify_signature --version 2 --keyfile {shown(str(SB_PUB))} "
                  f"{shown(str(img[what]))}")
    print("\nRead-only checks:")
    for c in read_only:
        print("  $ " + " ".join(shown(x) for x in c))
    print("\nIRREVERSIBLE eFuse burn:")
    print("  $ " + " ".join(shown(x) for x in burn))
    if sb:
        print("  $ " + " ".join(shown(x) for x in burn_sb))
    print("\nEncrypted settings, otadata, then the hardened images (plaintext; the first boot encrypts them):")
    for c in (provision, erase, flash):
        print("  $ " + " ".join(shown(x) for x in c))
    if sb:
        print(f"\nThen the first boot burns, Secure Boot stage ({mode} mode): "
              + ", ".join(f"{n}={v}" for n, v, *_ in sb_burns(chip, mode)))
        print("  then the flash encryption stage: " + ", ".join(f"{n}={v}" for n, v, *_ in fe_burns(chip, mode, sb)))
    else:
        print(f"\nThen the first boot burns ({mode} mode): " + ", ".join(f"{n}={v}" for n, v, *_ in burns(chip, mode)))
    wp = write_protect(mode, sb)
    if wp:
        print("  and write-protects " + ", ".join(n for n, _ in wp))
    if not args.execute:
        print("\nDRY RUN: nothing was run. Add --execute to do it (you will be asked to confirm).")
        return 0

    # ---- from here on, a real board ----
    need = [FE_KEY, NVS_KEY, img["bootloader"], img["partitions"], img["app"]]
    if sb:
        need += [SB_PUB, SB_DIGEST]
    for f in need:
        if not f.exists():
            raise HardenError(f"{shown(str(f))} is missing: run `harden keys` and "
                              f"`harden build --mode {mode}{' --secure-boot' if sb else ''}` first")
    if sb:
        # Before anything touches the board: a bootloader not signed with
        # this key would never boot once SECURE_BOOT_EN is burned.
        for what in ("bootloader", "app"):
            check_signed(img[what], what)
    if subprocess.run([sys.executable, str(FIRMWARE / "tools" / "provision.py"), *secrets, "--check"]).returncode != 0:
        raise HardenError(f"provision --check failed: fix {args.secrets or 'firmware/secrets.toml'} first")
    with tempfile.TemporaryDirectory(prefix="asterism-harden-") as tmp:
        os.chmod(tmp, 0o700)
        t = Path(tmp)
        r = run(esptool + ["read_mac"], capture_output=True, text=True)
        m = re.search(r"MAC:\s*([0-9a-f:]{17})", r.stdout)
        if r.returncode != 0 or not m or CHIP_NAMES[chip] not in r.stdout:
            raise HardenError(f"could not read an {CHIP_NAMES[chip]}'s MAC on that port")
        mac = m.group(1)
        js = t / "efuse.json"
        if run(espefuse(["summary", "--format", "json", "--file", str(js)], chip=chip, port=args.port),
               capture_output=True).returncode != 0:
            raise HardenError("could not read the board's eFuses")
        ef = json.loads(js.read_text())
        crypt = str(ef["SPI_BOOT_CRYPT_CNT"]["value"])
        purpose = str(ef["KEY_PURPOSE_0"]["value"])
        if crypt != "Disable":
            raise HardenError(f"flash encryption is already set on this board (SPI_BOOT_CRYPT_CNT {crypt}); stopping")
        key_done = purpose == "XTS_AES_128_KEY"
        if not key_done and purpose != "USER":
            raise HardenError(f"{KEY_BLOCK} is already used ({purpose}); stopping")
        sb_done = False
        if sb:
            if ef["SECURE_BOOT_EN"]["value"] not in (False, 0):
                raise HardenError("Secure Boot is already on on this board; stopping")
            sb_purpose = str(ef["KEY_PURPOSE_1"]["value"])
            sb_done = sb_purpose == SB_PURPOSE
            if not sb_done and sb_purpose != "USER":
                raise HardenError(f"{SB_BLOCK} is already used ({sb_purpose}); stopping")
            if sb_done:
                have = block_bytes(ef["BLOCK_KEY1"]["value"])
                if have != SB_DIGEST.read_bytes():
                    raise HardenError(f"{SB_BLOCK} holds another Secure Boot key's digest; stopping "
                                      "(only images signed with that key can ever boot on this board)")
        print(f"\nBoard {mac}: flash encryption off; {KEY_BLOCK} " +
              ("already holds an XTS key (an earlier run burned it; that step is skipped)" if key_done else "is free"))
        if sb:
            print(f"Secure Boot off; {SB_BLOCK} " +
                  ("already holds your key's digest (that step is skipped)" if sb_done else "is free"))
        print(BANNER)
        phrase = f"BURN {mac}"
        typed = input(f'Type "{phrase}" to burn eFuses on this board, anything else to stop: ').strip()
        if typed != phrase:
            print("harden: stopped; nothing was burned or written")
            return 1
        if not key_done:
            if run(burn).returncode != 0:
                raise HardenError("burn_key failed; check `espefuse summary` before trying again")
        if sb and not sb_done:
            if run(burn_sb).returncode != 0:
                raise HardenError("burn_key_digest failed (the flash encryption key is burned); check "
                                  "`espefuse summary` before trying again")
        nvs = t / "nvs-encrypted.bin"
        p = [x if x != nvs_img else str(nvs) for x in provision]
        if run(p).returncode != 0:
            raise HardenError("could not build the encrypted settings")
        if run(erase).returncode != 0:
            raise HardenError("erasing otadata failed (the key is burned; re-run `harden apply --execute`)")
        f = [x if x != nvs_img else str(nvs) for x in flash]
        if run(f).returncode != 0:
            raise HardenError("flashing failed (the key is burned; re-run `harden apply --execute`)")
    print(
        "\nDone writing. The board is restarting: its first boot "
        + ("enables Secure Boot, " if sb else "")
        + "encrypts the flash and burns the"
        "\nremaining eFuses. DO NOT UNPLUG IT for two minutes. Watch with `monitor`; expect"
        "\n'Using pre-loaded flash encryption key in efuse' and 'Flash encryption completed',"
        "\nthen the node starting with its settings."
    )
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("command", nargs="?", default="plan",
                    choices=["plan", "keys", "build", "simulate", "apply", "upgrade", "check-build"])
    ap.add_argument("dir", nargs="?", help="check-build: the build's output directory")
    ap.add_argument("--mode", choices=MODES)
    ap.add_argument("--board", choices=sorted(BOARDS), default="generic")
    ap.add_argument("--port", default=None, help="apply, upgrade: the board's serial port (never guessed)")
    ap.add_argument("--execute", action="store_true",
                    help="apply, upgrade: really do it (asks for confirmation)")
    ap.add_argument("--upgrade", action="store_true",
                    help="simulate: the upgrade from development mode (with --mode release --secure-boot)")
    ap.add_argument("--secure-boot", action="store_true",
                    help="plan, build, simulate, apply: add Secure Boot v2 (RSA-3072) to hardening")
    ap.add_argument("--features", default=None,
                    help="build: cargo features for the board crate (for example display, no-auth)")
    ap.add_argument("--secrets", default=None,
                    help="apply: the settings file to write (default firmware/secrets.toml)")
    args = ap.parse_args()
    sys.stdout.reconfigure(line_buffering=True)
    try:
        return {
            "plan": cmd_plan,
            "keys": cmd_keys,
            "build": cmd_build,
            "simulate": cmd_simulate,
            "apply": cmd_apply,
            "upgrade": cmd_upgrade,
            "check-build": cmd_check_build,
        }[args.command](args)
    except HardenError as e:
        print(f"harden: {e}", file=sys.stderr)
        return 1
    except (KeyboardInterrupt, EOFError):
        print("\nharden: stopped", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
