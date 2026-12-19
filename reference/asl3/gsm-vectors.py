#!/usr/bin/env python3
"""GSM 06.10 known-answer vectors from ASL3's own codec (TEST ONLY, issue #19).

Runs INSIDE the reference VM, as root (`reference/asl3/capture gsm` pipes it
over SSH). ASL3's codec_gsm links Debian's libgsm (libgsm.so.1), so this
script drives that libgsm two ways and checks they agree:

  * directly, through ctypes (gsm_create / gsm_encode / gsm_decode, the
    library's public API, default options: no WAV49, no FAST, no LTP_CUT);
  * through ASL3's Asterisk: `file convert` (res_convert, which it loads;
    codec_gsm does the work, the same translator chan_iax2 uses for IAX2
    format 0x2; format_gsm writes the 33-byte frames as they are).

It writes integer test signals that
crates/asterism-plugin-codec-gsm/tests/asl3_vectors.rs regenerates bit for
bit and prints FNV-1a 64 hashes and short excerpts of the results.

Vectors:
  tone1k-enc  1 kHz sine, peak 8000, 24000 samples (.sln) -> .gsm frames
  tone1k-dec  those frames -> .sln (libgsm's decoder)
  rich-enc    silence, full-scale noise, full-scale square, triangle sweep,
              low-level noise, +32767 and -32768 held (32000 samples) -> .gsm
  rich-dec    those frames -> .sln
  levels-enc  noise plus a 1 kHz tone at 16 levels (16000 samples) -> .gsm
  levels-dec  those frames -> .sln
  rand-dec    1000 random 33-byte frames with the 0xD signature (every
              parameter value, out-of-range lags) -> .sln
"""

import ctypes
import os
import struct
import subprocess
import sys

DIR = "/tmp/asl3ref-gsm"
TONE = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657]  # round(8000 sin(2 pi n / 8))
FRAME = 33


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


def levels():
    # Noise plus a 1 kHz tone at 16 levels, 1000 samples each, from about
    # -90 dBFS to full scale: every scaling and exponent path.
    rng = xorshift32(0x00C0FFEE)
    out = []
    for k in range(16):
        for i in range(1000):
            v = (s16(next(rng) >> 16) >> 1) + TONE[i % 8] * 2
            out.append(max(-32768, min(32767, v)) >> (15 - k))
    return out


def rand_frames():
    rng = xorshift32(0x0BADC0DE)
    out = bytearray()
    for _ in range(1000):
        f = bytearray(next(rng) >> 24 for _ in range(FRAME))
        f[0] = 0xD0 | (f[0] & 0x0F)
        out += f
    return bytes(out)


def fnv1a64(data):
    h = 0xCBF29CE484222325
    for b in data:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def sln(samples):
    return struct.pack("<%dh" % len(samples), *samples)


class Libgsm:
    def __init__(self):
        self.lib = ctypes.CDLL("libgsm.so.1")
        self.lib.gsm_create.restype = ctypes.c_void_p
        self.lib.gsm_destroy.argtypes = [ctypes.c_void_p]
        self.lib.gsm_encode.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
        self.lib.gsm_decode.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
        self.lib.gsm_decode.restype = ctypes.c_int

    def encode(self, pcm: bytes) -> bytes:
        g = self.lib.gsm_create()
        src = (ctypes.c_short * 160)()
        dst = (ctypes.c_ubyte * FRAME)()
        out = bytearray()
        for i in range(0, len(pcm) - 319, 320):
            ctypes.memmove(src, pcm[i:i + 320], 320)
            self.lib.gsm_encode(g, src, dst)
            out += bytes(dst)
        self.lib.gsm_destroy(g)
        return bytes(out)

    def decode(self, frames: bytes) -> bytes:
        g = self.lib.gsm_create()
        src = (ctypes.c_ubyte * FRAME)()
        dst = (ctypes.c_short * 160)()
        out = bytearray()
        for i in range(0, len(frames) - FRAME + 1, FRAME):
            ctypes.memmove(src, frames[i:i + FRAME], FRAME)
            assert self.lib.gsm_decode(g, src, dst) == 0
            out += bytes(dst)
        self.lib.gsm_destroy(g)
        return bytes(out)


def convert(src, dst):
    if os.path.exists(dst):
        os.remove(dst)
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
        "levels.sln": sln(levels()),
        "rand.gsm": rand_frames(),
    }
    for name, data in files.items():
        with open(os.path.join(DIR, name), "wb") as f:
            f.write(data)
    p = lambda n: os.path.join(DIR, n)  # noqa: E731
    lg = Libgsm()
    vec = {}
    vec["tone1k-enc"] = (convert(p("tone1k.sln"), p("tone1k.gsm")), lg.encode(files["tone1k.sln"]))
    vec["tone1k-dec"] = (convert(p("tone1k.gsm"), p("tone1k-dec.sln")), lg.decode(vec["tone1k-enc"][1]))
    vec["rich-enc"] = (convert(p("rich.sln"), p("rich.gsm")), lg.encode(files["rich.sln"]))
    vec["rich-dec"] = (convert(p("rich.gsm"), p("rich-dec.sln")), lg.decode(vec["rich-enc"][1]))
    vec["levels-enc"] = (convert(p("levels.sln"), p("levels.gsm")), lg.encode(files["levels.sln"]))
    vec["levels-dec"] = (convert(p("levels.gsm"), p("levels-dec.sln")), lg.decode(vec["levels-enc"][1]))
    vec["rand-dec"] = (convert(p("rand.gsm"), p("rand-dec.sln")), lg.decode(files["rand.gsm"]))
    if os.environ.get("GSM_VECTORS_DUMP"):
        for name, (_, direct) in vec.items():
            with open(p(name + ".bin"), "wb") as f:
                f.write(direct)
    print("# GSM vectors from ASL3's libgsm (FNV-1a 64 of the output): libgsm called directly,")
    print("# and ASL3's `file convert` (codec_gsm), which must agree")
    for name, (conv, direct) in vec.items():
        unit = "bytes" if name.endswith("enc") else "sln bytes"
        same = "yes" if conv == direct else "NO"
        print(f"{name:11s} len={len(direct):6d} {unit:9s} fnv1a64=0x{fnv1a64(direct):016x}"
              f"  file-convert-equal={same}")
    tone_enc, tone_dec = vec["tone1k-enc"][1], vec["tone1k-dec"][1]
    print("tone1k-enc first 2 frames:", tone_enc[:FRAME].hex(), tone_enc[FRAME:2 * FRAME].hex())
    print("tone1k-dec samples 160-175:", list(struct.unpack("<16h", tone_dec[320:352])))
    print("rand-dec first frame in:", files["rand.gsm"][:FRAME].hex())
    print("rand-dec first 16 samples:", list(struct.unpack("<16h", vec["rand-dec"][1][:32])))
    return 0 if all(c == d for c, d in vec.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
