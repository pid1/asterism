#!/usr/bin/env python3
"""Hardening a board: flash encryption and encrypted settings. Opt-in.

  !!!  Hardening burns eFuses. eFuses are one-time bits in the chip:   !!!
  !!!  nothing (no reflash, no erase, no tool) can ever undo them.     !!!

Published images burn no fuses; a board stays as it was unless its owner
runs `harden apply --execute` and types the confirmation. Everything else
here only reports, builds or simulates:

  harden [plan]       what hardening would do to a board, step by step (the default)
  harden keys         make the flash encryption key and NVS keys on this computer
  harden build        build the hardened firmware (your own update key required)
  harden simulate     run the eFuse steps against a VIRTUAL eFuse file (no board)
  harden apply        print the exact commands for a board (a dry run) ...
  harden apply --execute   ... or run them, after a typed confirmation
  harden check-build DIR   fail if a normal build's sdkconfig would burn eFuses

Options: --mode release|development (required for build, simulate and apply;
the plan shows both), --board generic|e290|nanit|magtag (default generic),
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
  development key).

Key files live in firmware/hardening.local/ (gitignored), mode 600. Back them
up somewhere safe and offline.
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
STATE = FIRMWARE / "hardening.local"
FE_KEY = STATE / "flash-encryption-key.bin"
NVS_KEY = STATE / "nvs-keys.bin"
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

# What the hardened bootloader (first boot) and app burn, per chip and
# mode, from ESP-IDF v5.5.5's flash_encrypt.c and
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


def build_dir(board: str, mode: str) -> Path:
    chip = BOARDS[board]["chip"]
    return FIRMWARE / "target" / f"hardened-{mode}" / f"xtensa-{chip}-espidf" / "release"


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
    print(BANNER)
    print(
        f"\nBoard: {args.board} ({chip_name}). This is a dry run: nothing is built, written or burned.\n"
        "\nWhat hardening does, in order (`harden apply --execute` runs steps 4 to 7):\n"
        "\n 1. `harden keys`: generate on this computer, in firmware/hardening.local/ (mode 600):"
        "\n      flash-encryption-key.bin  (espsecure generate_flash_encryption_key, 256 bits)"
        "\n      nvs-keys.bin              (ESP-IDF's NVS generator: the XTS keys for settings)"
        "\n    Back both up offline. Anyone with them and the board can read its settings."
        "\n 2. Your own update signing key (asterism-ota-tool keygen). A hardened board takes"
        "\n    updates only for '<board>-hardened' builds signed with it; the public development"
        "\n    key is refused."
        "\n 3. `harden build --mode M`: the hardened firmware (sdkconfig.hardened +"
        "\n    sdkconfig.hardened-M) in firmware/target/hardened-M/."
        f"\n 4. Read-only checks of the board: chip ({chip_name}), MAC, and that flash encryption is"
        f"\n    off and {KEY_BLOCK} is empty (esptool read_mac, espefuse summary)."
        "\n 5. Your typed confirmation, naming the board's MAC."
        f"\n 6. BURN (irreversible): espefuse burn_key {KEY_BLOCK} flash-encryption-key.bin XTS_AES_128_KEY"
        "\n    (the key becomes unreadable and unchangeable; the chip can still boot plain"
        "\n    firmware until step 7's first boot)."
        f"\n 7. Flash, in plaintext, with esptool: the hardened bootloader ({b['boot']:#x}), partition table"
        f"\n    (0x8000), app (ota_0, {parts['ota_0'][0]:#x}), nvs_keys ({parts['nvs_keys'][0]:#x}),"
        f"\n    the settings from secrets.toml encrypted with nvs-keys.bin (nvs, {parts['nvs'][0]:#x}),"
        f"\n    and erase otadata ({parts['otadata'][0]:#x}). The board then restarts and its new"
        "\n    bootloader, on this FIRST BOOT, encrypts the flash in place with the burned key"
        "\n    (about a minute: do not unplug it) and burns the eFuses below."
    )
    for m in modes:
        print(f"\nFirst boot burns, --mode {m}:")
        for name, value, who, what in burns(chip, m):
            print(f"    {name} = {value:<3} ({who}) {what}")
        for name in WRITE_PROTECT[m]:
            print(f"    write-protect {name} (bootloader)")
    print(
        "\nrelease: protects a lost or stolen board's settings (flash cannot be read back over"
        "\n  USB; only images encrypted with your key boot). Updates then come over the network;"
        "\n  USB recovery needs your flash-encryption-key.bin (espsecure encrypt_flash_data)."
        "\ndevelopment: for trying it on a spare board. Not a protection: anyone with the board can"
        "\n  have the chip encrypt and run their own firmware, which can then read the settings."
        "\n\nAfter hardening, `provision` finds firmware/hardening.local/nvs-keys.bin and writes"
        "\nencrypted settings (plaintext writes over USB still work in Secure Download Mode)."
        "\n\nNext: `harden simulate --mode M` runs steps 6 and the first-boot burns against a"
        "\nvirtual eFuse file, and `harden apply --mode M --port P` prints the exact commands."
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
    print("Back up firmware/hardening.local/ offline. Do not commit it (it is gitignored).")
    return 0


# --------------------------------------------------------------------------
# build
# --------------------------------------------------------------------------

def cmd_build(args) -> int:
    mode = need_mode(args)
    pub = os.environ.get("ASTERISM_OTA_PUBKEY_FILE", "")
    if not pub:
        raise HardenError(
            "set ASTERISM_OTA_PUBKEY_FILE to your own update public key: a hardened board must "
            "not accept updates signed with the public development key (docs/updates.md)"
        )
    pub_path = Path(pub) if Path(pub).is_absolute() else REPO / pub
    if pub_path.read_bytes() == DEV_PUB.read_bytes():
        raise HardenError("ASTERISM_OTA_PUBKEY_FILE is the development key; use your own")
    b = BOARDS[args.board]
    crate, chip = b["crate"], b["chip"]
    defaults = ";".join(str(FIRMWARE / f) for f in
                        ("sdkconfig.defaults", "sdkconfig.hardened", f"sdkconfig.hardened-{mode}"))
    env = dict(os.environ)
    env.update({
        "ESP_IDF_SDKCONFIG_DEFAULTS": defaults,
        "CARGO_TARGET_DIR": str(FIRMWARE / "target" / f"hardened-{mode}"),
        "ASTERISM_HARDENED": "1",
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
    print(f"harden build: {crate}, {mode} mode (building is safe: nothing touches a board)")
    cargo = ["cargo", "build", "--release", "-p", crate, "--target", f"xtensa-{chip}-espidf"]
    if args.features:
        cargo += ["--features", args.features]
    if run(cargo, cwd=FIRMWARE, env=env).returncode != 0:
        raise HardenError("the hardened build failed")
    out = build_dir(args.board, mode)
    for cmd in (
        ["espflash", "save-image", "-S", "--chip", chip, str(out / crate), str(out / f"{crate}.bin")],
        ["espflash", "partition-table", "-S", "--to-binary", "-o", str(out / "partitions.bin"),
         str(FIRMWARE / b["partitions"])],
    ):
        if run(cmd, cwd=FIRMWARE, capture_output=True).returncode != 0:
            raise HardenError(f"{cmd[1]} failed")
    sdk = generated_sdkconfig(out)
    have = sdkconfig_values(sdk)
    want = ["CONFIG_SECURE_FLASH_ENC_ENABLED", "CONFIG_NVS_ENCRYPTION",
            f"CONFIG_SECURE_FLASH_ENCRYPTION_MODE_{mode.upper()}"]
    missing = [k for k in want if have.get(k) != "y"]
    if missing:
        raise HardenError(f"the build's sdkconfig lacks {', '.join(missing)}")
    boot = (out / "bootloader.bin").stat().st_size
    room = 0x8000 - b["boot"]
    if boot > room:
        raise HardenError(f"the hardened bootloader is {boot} bytes; it must fit in {room} "
                          f"({b['boot']:#x} to the partition table at 0x8000)")
    print(f"✓ hardened {mode} build in {shown(str(out))} (bootloader {boot} bytes)")
    return 0


def generated_sdkconfig(out: Path) -> Path:
    found = sorted(out.glob("build/esp-idf-sys-*/out/sdkconfig"), key=lambda p: p.stat().st_mtime)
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
    keep = ["SPI_BOOT_CRYPT_CNT", "KEY_PURPOSE_0", "BLOCK_KEY0"] + [b[0] for b in burns(chip, "release")]
    return {k: (d[k]["value"], d[k]["readable"], d[k]["writeable"]) for k in keep if k in d}


def cmd_simulate(args) -> int:
    mode = need_mode(args)
    chip = BOARDS[args.board]["chip"]
    print(f"harden simulate --mode {mode} --board {args.board} ({CHIP_NAMES[chip]}): VIRTUAL eFuses "
          "in a temporary file; no board is contacted.")
    with tempfile.TemporaryDirectory(prefix="asterism-virt-efuse-") as tmp:
        t = Path(tmp)
        efuse = t / "efuse.bin"
        key = t / "throwaway-key.bin"  # never the real key
        key.write_bytes(os.urandom(32))
        steps = [
            (["summary", "--format", "json", "--file", str(t / "before.json")], "read the blank eFuses"),
            (["--do-not-confirm", "burn_key", KEY_BLOCK, str(key), "XTS_AES_128_KEY"],
             "step 6: what `apply --execute` burns"),
        ]
        burn = []
        for name, value, _who, _what in burns(chip, mode):
            burn += [name, value]
        steps.append((["--do-not-confirm", "burn_efuse", *burn], "first boot: what the bootloader and app burn"))
        if WRITE_PROTECT[mode]:
            steps.append((["--do-not-confirm", "write_protect_efuse", *WRITE_PROTECT[mode]],
                          "first boot: write protection"))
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
        key_after = after.get("BLOCK_KEY0")
        if key_after and key_after[1]:
            raise HardenError("the key block is still readable after burn_key")
    print(f"\n✓ simulation passed: every eFuse name and value is valid for the {CHIP_NAMES[chip]} in this "
          "esptool, and the key block ends read-protected. A simulation does not show the real "
          "bootloader's behaviour: see docs/security.md for what is unverified.")
    return 0


# --------------------------------------------------------------------------
# apply (dry run unless --execute)
# --------------------------------------------------------------------------

def cmd_apply(args) -> int:
    mode = need_mode(args)
    if not args.port:
        raise HardenError("--port is required (the board to harden)")
    b = BOARDS[args.board]
    crate, chip = b["crate"], b["chip"]
    out = build_dir(args.board, mode)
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
    secrets = ["--secrets", args.secrets] if args.secrets else []
    provision = [sys.executable, str(FIRMWARE / "tools" / "provision.py"), *secrets, "--nvs-key", str(NVS_KEY),
                 "--no-flash", "--out", nvs_img]
    erase = esptool + ["erase_region", hex(parts["otadata"][0]), hex(parts["otadata"][1])]
    flash = esptool + [
        "write_flash",
        hex(b["boot"]), str(out / "bootloader.bin"),
        "0x8000", str(out / "partitions.bin"),
        hex(parts["ota_0"][0]), str(out / f"{crate}.bin"),
        hex(parts["nvs_keys"][0]), str(NVS_KEY),
        hex(parts["nvs"][0]), nvs_img,
    ]
    print(BANNER)
    print(f"\nharden apply --mode {mode} --board {args.board} --port {args.port}")
    print("\nRead-only checks:")
    for c in read_only:
        print("  $ " + " ".join(shown(x) for x in c))
    print("\nIRREVERSIBLE eFuse burn:")
    print("  $ " + " ".join(shown(x) for x in burn))
    print("\nEncrypted settings, otadata, then the hardened images (plaintext; the first boot encrypts them):")
    for c in (provision, erase, flash):
        print("  $ " + " ".join(shown(x) for x in c))
    print(f"\nThen the first boot burns ({mode} mode): " + ", ".join(f"{n}={v}" for n, v, *_ in burns(chip, mode)))
    if not args.execute:
        print("\nDRY RUN: nothing was run. Add --execute to do it (you will be asked to confirm).")
        return 0

    # ---- from here on, a real board ----
    for f in (FE_KEY, NVS_KEY, out / "bootloader.bin", out / "partitions.bin", out / f"{crate}.bin"):
        if not f.exists():
            raise HardenError(f"{shown(str(f))} is missing: run `harden keys` and `harden build --mode {mode}` first")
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
        print(f"\nBoard {mac}: flash encryption off; {KEY_BLOCK} " +
              ("already holds an XTS key (an earlier run burned it; that step is skipped)" if key_done else "is free"))
        print(BANNER)
        phrase = f"BURN {mac}"
        typed = input(f'Type "{phrase}" to burn eFuses on this board, anything else to stop: ').strip()
        if typed != phrase:
            print("harden: stopped; nothing was burned or written")
            return 1
        if not key_done:
            if run(burn).returncode != 0:
                raise HardenError("burn_key failed; check `espefuse summary` before trying again")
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
        "\nDone writing. The board is restarting: its first boot encrypts the flash and burns the"
        "\nremaining eFuses. DO NOT UNPLUG IT for two minutes. Watch with `monitor`; expect"
        "\n'Using pre-loaded flash encryption key in efuse' and 'Flash encryption completed',"
        "\nthen the node starting with its settings."
    )
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("command", nargs="?", default="plan",
                    choices=["plan", "keys", "build", "simulate", "apply", "check-build"])
    ap.add_argument("dir", nargs="?", help="check-build: the build's output directory")
    ap.add_argument("--mode", choices=MODES)
    ap.add_argument("--board", choices=sorted(BOARDS), default="generic")
    ap.add_argument("--port", default=None, help="apply: the board's serial port (never guessed)")
    ap.add_argument("--execute", action="store_true", help="apply: really do it (asks for confirmation)")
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
