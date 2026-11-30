#!/usr/bin/env python3
"""Fails if a built firmware image contains any credential from secrets.toml.

The firmware must be credential-free (configuration comes from NVS at boot).
This searches the given files (the app ELF, the flashable app image, the
bootloader) for the values of wifi_ssid, wifi_pass, node_password and
test_client_secret from the secrets file, as raw bytes and as UTF-16LE.
It never prints a value: only the key name and the file.

Values shorter than MIN_LEN bytes are reported as not checked, as they could
match by chance.

Usage: check_image_secrets.py [--secrets PATH] FILE...
Exit 0: no secrets found (or no secrets file). Exit 1: found. Exit 2: usage.
"""

from __future__ import annotations

import argparse
import importlib.util
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
KEYS = ["wifi_ssid", "wifi_pass", "node_password", "test_client_secret"]
MIN_LEN = 6


def load_parser():
    spec = importlib.util.spec_from_file_location("provision", HERE / "provision.py")
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod.parse_secrets


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--secrets", type=Path, default=HERE.parent / "secrets.toml")
    ap.add_argument("files", nargs="+", type=Path)
    args = ap.parse_args()
    if not args.secrets.exists():
        print(f"secrets check: no {args.secrets}, nothing to compare against")
        return 0
    values = load_parser()(args.secrets.read_text())
    blobs = {}
    for f in args.files:
        if not f.exists():
            print(f"secrets check: {f} does not exist", file=sys.stderr)
            return 2
        blobs[f] = f.read_bytes()
    found = False
    checked = []
    for k in KEYS:
        v = values.get(k, "")
        if not v:
            continue
        raw = v.encode()
        if len(raw) < MIN_LEN:
            print(f"secrets check: {k} not checked (shorter than {MIN_LEN} bytes)")
            continue
        checked.append(k)
        for f, data in blobs.items():
            if raw in data or v.encode("utf-16-le") in data:
                print(f"secrets check: FOUND {k} in {f}")
                found = True
    names = ", ".join(str(f.name) for f in blobs)
    if found:
        print("secrets check: FAILED: the image contains credentials")
        return 1
    print(f"secrets check: passed: {', '.join(checked) or 'nothing'} absent from {names}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
