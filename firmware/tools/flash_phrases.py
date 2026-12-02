#!/usr/bin/env python3
"""Writes an announcement phrase bank into a board's `phrases` flash
partition, erases it, or checks that firmware images leave it alone.

The `phrases` partition (firmware/partitions.csv) holds one phrase bank
(format: crates/asterism-plugin-announce/src/bank.rs). The firmware maps it
at boot; when it is erased or holds anything that is not a valid bank, the
node announces with tones and CW instead.

  flash_phrases.py BANK [--port P] [--flasher auto|espflash|esptool] [--dry-run]
      checks BANK (magic, version, CRC-32, fits the partition) and writes it
      at the partition's offset; nothing else on the board changes
  flash_phrases.py --erase [--port P] [--flasher ...] [--dry-run]
      erases the partition (the board falls back to tones and CW)
  flash_phrases.py --check-image IMAGE...
      fails if a merged firmware image written at 0x0 would reach the
      partition (used by `build-firmware`)
  flash_phrases.py --where
      prints the partition's offset and size

Needs espflash on PATH or esptool for this Python (as provision.py).
Standard library only otherwise.
"""

from __future__ import annotations

import argparse
import importlib.util
import os
import shutil
import struct
import subprocess
import sys
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from portlock import PortBusy, PortLock, ports_for  # noqa: E402

FIRMWARE = Path(__file__).resolve().parent.parent
PARTITIONS = FIRMWARE / "partitions.csv"
LABEL = "phrases"

MAGIC = b"ASPB"
VERSION = 1
ENCODING_ULAW_8K = 1
HEADER_LEN = 20
ENTRY_LEN = 12


class PhrasesError(Exception):
    pass


def _num(s: str) -> int:
    s = s.strip().upper()
    mult = 1
    if s.endswith("K"):
        mult, s = 1024, s[:-1]
    elif s.endswith("M"):
        mult, s = 1024 * 1024, s[:-1]
    return int(s, 0) * mult


def partition(name: str = LABEL, csv_text: str | None = None) -> tuple[int, int]:
    """(offset, size) of partition `name`, computed from partitions.csv the
    way ESP-IDF's gen_esp32part does for empty offsets (first partition at
    0x9000; data aligned to 4 KiB, apps to 64 KiB)."""
    text = csv_text if csv_text is not None else PARTITIONS.read_text()
    offset = 0x9000
    for line in text.splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        cols = [c.strip() for c in line.split(",")]
        pname, ptype, _sub, off, size = cols[:5]
        align = 0x10000 if ptype == "app" else 0x1000
        if off:
            offset = _num(off)
        elif offset % align:
            offset += align - offset % align
        if pname == name:
            return offset, _num(size)
        offset += _num(size)
    raise PhrasesError(f"no `{name}` partition in {PARTITIONS.name}")


def check_bank(data: bytes, capacity: int) -> tuple[int, int]:
    """Checks a bank as the firmware will. Returns (clips, bytes used)."""
    if len(data) < HEADER_LEN or data[:4] != MAGIC:
        raise PhrasesError("not a phrase bank (bad magic)")
    version, encoding, _r, count, _r2, data_len, crc = struct.unpack_from("<HBBHHII", data, 4)
    if version != VERSION:
        raise PhrasesError(f"unsupported bank version {version}")
    if encoding != ENCODING_ULAW_8K:
        raise PhrasesError(f"unsupported encoding {encoding}")
    total = HEADER_LEN + count * ENTRY_LEN + data_len
    if total > len(data):
        raise PhrasesError("truncated")
    if zlib.crc32(data[HEADER_LEN:total]) != crc:
        raise PhrasesError("checksum mismatch")
    prev = -1
    for i in range(count):
        ident, _r, off, length = struct.unpack_from("<HHII", data, HEADER_LEN + i * ENTRY_LEN)
        if ident <= prev or off + length > data_len:
            raise PhrasesError("bad index")
        prev = ident
    if total > capacity:
        raise PhrasesError(f"bank is {total} bytes; the `{LABEL}` partition holds {capacity}")
    return count, total


def pick_flasher(choice: str) -> str:
    has_espflash = shutil.which("espflash") is not None
    has_esptool = importlib.util.find_spec("esptool") is not None
    if choice == "espflash" and not has_espflash:
        raise PhrasesError("espflash is not on PATH")
    if choice == "esptool" and not has_esptool:
        raise PhrasesError("esptool is not installed for this Python (see requirements-provision.txt)")
    if choice != "auto":
        return choice
    if has_espflash:
        return "espflash"
    if has_esptool:
        return "esptool"
    raise PhrasesError("neither espflash (on PATH) nor esptool (for this Python) was found")


def write_cmd(flasher: str, port: str | None, offset: int, bank: Path) -> list[str]:
    if flasher == "esptool":
        cmd = [sys.executable, "-m", "esptool", "--chip", "esp32s3"]
        if port:
            cmd += ["--port", port]
        return cmd + ["write-flash", hex(offset), str(bank)]
    cmd = ["espflash", "write-bin", "--non-interactive"]
    if port:
        cmd += ["--port", port]
    return cmd + [hex(offset), str(bank)]


def erase_cmd(flasher: str, port: str | None, offset: int, size: int) -> list[str]:
    if flasher == "esptool":
        cmd = [sys.executable, "-m", "esptool", "--chip", "esp32s3"]
        if port:
            cmd += ["--port", port]
        return cmd + ["erase-region", hex(offset), hex(size)]
    cmd = ["espflash", "erase-region", "--non-interactive"]
    if port:
        cmd += ["--port", port]
    return cmd + [hex(offset), hex(size)]


def check_images(images: list[str]) -> None:
    offset, _ = partition()
    for img in images:
        n = Path(img).stat().st_size
        if n > offset:
            raise PhrasesError(f"{img} is {n} bytes: written at 0x0 it would overwrite `{LABEL}` at {offset:#x}")
        print(f"{img}: {n} bytes, ends below `{LABEL}` at {offset:#x}")


def run(cmd: list[str], dry_run: bool) -> None:
    print(" ".join(cmd))
    if dry_run:
        return
    # One user of the port at a time: a monitor reading the port would stall
    # the flasher (portlock.py).
    port = cmd[cmd.index("--port") + 1] if "--port" in cmd else None
    try:
        with PortLock(ports_for(port), "flash-phrases", check_open=True):
            r = subprocess.run(cmd)
    except PortBusy as e:
        raise PhrasesError(str(e)) from None
    if r.returncode != 0:
        raise PhrasesError(f"{cmd[0]} failed (exit {r.returncode})")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("bank", nargs="?", type=Path)
    ap.add_argument("--erase", action="store_true")
    ap.add_argument("--check-image", nargs="+", metavar="IMAGE")
    ap.add_argument("--where", action="store_true")
    ap.add_argument("--port", default=os.environ.get("ESPFLASH_PORT"))
    ap.add_argument("--flasher", choices=["auto", "espflash", "esptool"], default="auto")
    ap.add_argument("--dry-run", action="store_true", help="print the flasher command and stop")
    a = ap.parse_args()
    try:
        offset, size = partition()
        if a.where:
            print(f"{LABEL}: offset {offset:#x}, size {size:#x} ({size // 1024} KiB)")
            return 0
        if a.check_image:
            check_images(a.check_image)
            return 0
        if a.erase == (a.bank is not None):
            ap.error("give a BANK file or --erase")
        flasher = "espflash" if a.dry_run and a.flasher == "auto" else pick_flasher(a.flasher)
        if a.erase:
            print(f"erasing `{LABEL}` ({size // 1024} KiB at {offset:#x}): the node will use tones and CW")
            run(erase_cmd(flasher, a.port, offset, size), a.dry_run)
            return 0
        clips, used = check_bank(a.bank.read_bytes(), size)
        print(f"{a.bank}: version {VERSION}, {clips} clips, {used} bytes, CRC ok; "
              f"writing at {offset:#x} ({used * 100 // size}% of `{LABEL}`)")
        run(write_cmd(flasher, a.port, offset, a.bank), a.dry_run)
    except (PhrasesError, OSError) as e:
        print(f"flash_phrases: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
