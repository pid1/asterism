#!/usr/bin/env python3
"""ADPCM known-answer vectors from ASL3's own codec (TEST ONLY, issue #18).

Runs INSIDE the reference VM, as root (`reference/asl3/capture adpcm` pipes
it over SSH). It writes integer test signals that
crates/asterism-plugin-codec-adpcm/tests/asl3_vectors.rs regenerates bit for
bit, has ASL3's Asterisk convert them with `file convert` (res_convert, which
it loads; codec_adpcm does the work, the same translator chan_iax2 uses for
IAX2 format 0x20), and prints FNV-1a 64 hashes and short excerpts of the
results. Nothing here is taken from any codec's source code: the VM is used
as a black box.

Vectors:
  tone1k-enc  1 kHz sine, peak 8000, 24000 samples (.sln) -> .vox bytes
  tone1k-dec  those .vox bytes -> .sln (ASL3's decoder)
  rich-enc    silence, full-scale noise, full-scale square, triangle sweep,
              low-level noise, +32767 and -32768 held (32000 samples) -> .vox
  rand-dec    16000 random bytes (every code, step and the clamp) -> .sln
"""

import os
import struct
import subprocess
import sys

DIR = "/tmp/asl3ref-adpcm"
TONE = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657]  # round(8000 sin(2 pi n / 8))


def xorshift32(state):
    while True:
        state ^= (state << 13) & 0xFFFFFFFF
        state ^= state >> 17
        state ^= (state << 5) & 0xFFFFFFFF
        yield state


def s16(v):
    v &= 0xFFFF
    return v - 0x10000 if v & 0x8000 else v


def rich():
    rng = xorshift32(0x12345678)
    out = [0] * 2000
    out += [s16(next(rng) >> 16) for _ in range(8000)]
    out += [32767 if (i // 20) % 2 else -32768 for i in range(4000)]
    phase = 0
    for i in range(8000):
        phase = (phase + 50 + i // 4) & 0xFFFF
        tri = phase if phase < 0x8000 else 0xFFFF - phase
        out.append(tri - 16384)
    out += [s16(next(rng) >> 16) >> 9 for _ in range(4000)]
    out += [32767] * 2000 + [-32768] * 2000 + [0] * 2000
    return out


def rand_bytes():
    rng = xorshift32(0x0BADC0DE)
    return bytes(next(rng) >> 24 for _ in range(16000))


def fnv1a64(data):
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def sln(samples):
    return struct.pack("<%dh" % len(samples), *samples)


def convert(src, dst):
    for p in (dst,):
        if os.path.exists(p):
            os.remove(p)
    subprocess.run(["asterisk", "-rx", f"file convert {src} {dst}"], check=True,
                   capture_output=True, timeout=30)
    with open(dst, "rb") as f:
        return f.read()


def main():
    os.makedirs(DIR, exist_ok=True)
    os.chmod(DIR, 0o777)
    subprocess.run(["asterisk", "-rx", "module load res_convert.so"], capture_output=True,
                   timeout=30)
    files = {
        "tone1k.sln": sln([TONE[i % 8] for i in range(24000)]),
        "rich.sln": sln(rich()),
        "rand.vox": rand_bytes(),
    }
    for name, data in files.items():
        with open(os.path.join(DIR, name), "wb") as f:
            f.write(data)
    p = lambda n: os.path.join(DIR, n)  # noqa: E731
    tone_vox = convert(p("tone1k.sln"), p("tone1k.vox"))
    tone_dec = convert(p("tone1k.vox"), p("tone1k-dec.sln"))
    rich_vox = convert(p("rich.sln"), p("rich.vox"))
    rand_dec = convert(p("rand.vox"), p("rand-dec.sln"))
    print("# ADPCM vectors from ASL3's codec_adpcm via `file convert` (FNV-1a 64 of the output)")
    for name, data, unit in (("tone1k-enc", tone_vox, "bytes"), ("tone1k-dec", tone_dec, "sln bytes"),
                             ("rich-enc", rich_vox, "bytes"), ("rand-dec", rand_dec, "sln bytes")):
        print(f"{name:11s} len={len(data):6d} {unit:9s} fnv1a64=0x{fnv1a64(data):016x}")
    print("tone1k-enc first 80 bytes:", tone_vox[:80].hex())
    print("tone1k-dec first 16 samples:", list(struct.unpack("<16h", tone_dec[:32])))
    print("rand-dec first 32 bytes in:", files["rand.vox"][:32].hex())
    print("rand-dec first 64 samples:", list(struct.unpack("<64h", rand_dec[:128])))
    return 0


if __name__ == "__main__":
    sys.exit(main())
