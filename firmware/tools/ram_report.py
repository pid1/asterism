#!/usr/bin/env python3
"""Prints an ESP32-S3 (or ESP32-S2) firmware's static internal RAM: IRAM (code and
vectors kept in SRAM) and DRAM (initialised data, zeroed data, no-init),
from the ELF's section sizes. On the ESP32-S3 both come out of the same
512 KiB of SRAM, so every byte here is a byte less internal heap.

`build-firmware` runs it after each build so a change in static RAM shows
up in review. Uses `xtensa-esp32s3-elf-size` (or the S2 one, for an ELF
built for xtensa-esp32s2-espidf) from the toolchain ESP-IDF installed in
firmware/.embuild (or from PATH).

Usage: ram_report.py <elf> [--top N]
  --top N   also list the N largest symbols in IRAM and in DRAM
"""

from __future__ import annotations

import argparse
import glob
import shutil
import subprocess
import sys
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parent.parent
# Address windows of the ESP32-S3's internal SRAM as the data bus (DRAM)
# and the instruction bus (IRAM) see it (technical reference manual,
# "System and Memory").
# The ESP32-S2's windows (for the MagTag) are its own.
WINDOWS = {
    "esp32s3": ((0x3FC88000, 0x3FD00000), (0x40370000, 0x403E0000)),
    "esp32s2": ((0x3FFB0000, 0x40000000), (0x40020000, 0x40070000)),
}


def chip(elf: str) -> str:
    """The chip an ELF was built for, from the target directory it is in."""
    return "esp32s2" if "xtensa-esp32s2-espidf" in str(Path(elf).resolve()) else "esp32s3"


def tool(name: str) -> str:
    found = sorted(glob.glob(str(FIRMWARE / ".embuild/espressif/tools/xtensa-esp-elf/*/xtensa-esp-elf/bin" / name)))
    if found:
        return found[-1]
    path = shutil.which(name)
    if path:
        return path
    sys.exit(f"ram_report: {name} not found (build the firmware once so embuild installs the toolchain)")


def sections(elf: str) -> dict[str, int]:
    out = subprocess.run([tool(f"xtensa-{chip(elf)}-elf-size"), "-A", elf], capture_output=True, text=True, check=True).stdout
    sec = {}
    for line in out.splitlines():
        p = line.split()
        if len(p) == 3 and p[1].isdigit():
            sec[p[0]] = int(p[1])
    return sec


def figures(sec: dict[str, int]) -> dict[str, int]:
    iram = sum(v for k, v in sec.items() if k.startswith(".iram0") and k != ".iram0.bss")
    return {
        "iram": iram,
        "data": sec.get(".dram0.data", 0),
        "bss": sec.get(".dram0.bss", 0),
        "noinit": sec.get(".noinit", 0),
    }


def largest(elf: str, n: int) -> None:
    out = subprocess.run([tool(f"xtensa-{chip(elf)}-elf-nm"), "-S", "--size-sort", elf],
                         capture_output=True, text=True, check=True).stdout
    DRAM, IRAM = WINDOWS[chip(elf)]
    found: dict[str, list[tuple[int, str]]] = {"IRAM": [], "DRAM": []}
    for line in out.splitlines():
        p = line.split(maxsplit=3)
        if len(p) < 4:
            continue
        addr, size, name = int(p[0], 16), int(p[1], 16), p[3]
        if DRAM[0] <= addr < DRAM[1]:
            found["DRAM"].append((size, name))
        elif IRAM[0] <= addr < IRAM[1]:
            found["IRAM"].append((size, name))
    for label, syms in found.items():
        print(f"  largest in {label}:")
        for size, name in sorted(syms, reverse=True)[:n]:
            print(f"    {size:7d}  {name[:100]}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("elf")
    ap.add_argument("--top", type=int, default=0)
    a = ap.parse_args()
    f = figures(sections(a.elf))
    dram = f["data"] + f["bss"] + f["noinit"]
    total = f["iram"] + dram
    print(
        f"static internal RAM: {total / 1024:.1f} KiB = IRAM {f['iram'] / 1024:.1f} KiB "
        f"+ DRAM {dram / 1024:.1f} KiB (data {f['data']} B, bss {f['bss']} B, noinit {f['noinit']} B)"
    )
    if a.top:
        largest(a.elf, a.top)
    return 0


if __name__ == "__main__":
    sys.exit(main())
