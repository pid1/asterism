#!/usr/bin/env python3
"""Regenerates the Secure Boot v2 test fixtures in this directory.

Run it with a Python that has esptool's espsecure (ESP-IDF's, in
firmware/.embuild after a firmware build):

    firmware/.embuild/espressif/python_env/idf5.5_py3.12_env/bin/python \\
        crates/asterism-plugin-ota/tests/data/secure-boot/make_fixtures.py

It makes two throwaway RSA-3072 keys in a temporary directory, signs the
test image (`image()`, rebuilt byte for byte by tests/secure_boot.rs) with
`espsecure sign_data --version 2`, keeps only the 4096-byte signature
sectors and the public key digests, and deletes the keys. No private key
is ever written here.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SECTOR = 4096
SHORT = 0xF000


def image() -> bytes:
    """A 64 KiB stand-in for an ESP32-S3 app image padded for Secure Boot:
    image header, one segment header, an app descriptor saying version
    1.2.3, then a byte pattern."""
    b = bytearray(0x10000)
    b[0] = 0xE9  # magic
    b[1] = 1  # segments
    b[12] = 9  # chip id: ESP32-S3
    b[32:36] = (0xABCD5432).to_bytes(4, "little")  # app descriptor magic
    b[48:53] = b"1.2.3"
    for i in range(80, len(b)):
        b[i] = i % 251
    return bytes(b)


def espsecure(*args: str) -> None:
    subprocess.run([sys.executable, "-m", "espsecure", *args], check=True, capture_output=True)


def main() -> None:
    tmp = Path(tempfile.mkdtemp(prefix="asterism-sb-fixture-"))
    try:
        (tmp / "image.bin").write_bytes(image())
        for k in ("a", "b"):
            espsecure("generate_signing_key", "--version", "2", "--scheme", "rsa3072", str(tmp / f"{k}.pem"))
            espsecure("digest_sbv2_public_key", "--keyfile", str(tmp / f"{k}.pem"),
                      "--output", str(HERE / f"key-{k}.digest"))
        # One block, key A.
        espsecure("sign_data", "--version", "2", "--keyfile", str(tmp / "a.pem"),
                  "--output", str(tmp / "one.bin"), str(tmp / "image.bin"))
        # Two blocks: key B first, then key A.
        espsecure("sign_data", "--version", "2", "--keyfile", str(tmp / "b.pem"), str(tmp / "a.pem"),
                  "--output", str(tmp / "two.bin"), str(tmp / "image.bin"))
        # Key A over the image cut to 60 KiB: signed, but not padded to 64 KiB.
        (tmp / "short.bin").write_bytes(image()[:SHORT])
        espsecure("sign_data", "--version", "2", "--keyfile", str(tmp / "a.pem"),
                  "--output", str(tmp / "short-signed.bin"), str(tmp / "short.bin"))
        for name, out, length in (("one.bin", "key-a.sig", len(image())),
                                  ("two.bin", "keys-b-a.sig", len(image())),
                                  ("short-signed.bin", "key-a-short.sig", SHORT)):
            signed = (tmp / name).read_bytes()
            assert signed[:-SECTOR] == image()[:length] and len(signed) == length + SECTOR
            (HERE / out).write_bytes(signed[-SECTOR:])
    finally:
        shutil.rmtree(tmp)
    print("wrote key-a.digest, key-b.digest, key-a.sig, keys-b-a.sig, key-a-short.sig")


if __name__ == "__main__":
    main()
