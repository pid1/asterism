#!/usr/bin/env python3
"""Builds an announcement phrase bank from the AllStarLink sound files on
your own ASL3 node, for `flash-phrases`.

Asterism ships no voice audio. This tool reads a local copy of your node's
`/usr/share/asterisk/sounds/en` directory (see docs/announcements.md for how
to copy it), picks the file for each phrase in
crates/asterism-plugin-announce/phrases.txt, and writes a bank on your
machine. Neither the sound files nor the bank built from them belong in the
Asterism repository: their licence is not stated by the package that
installs them.

  build_phrases.py --from-asl DIR [--out FILE] [--listen WAV]

  --from-asl  your copy of sounds/en (holding digits/ and rpt/)
  --out       the bank to write (default: target/phrases-asl.bin in this
              repository, which git ignores)
  --listen    also write a WAV to listen to: a status announcement as the
              node would play it, then every clip in the bank

For each phrase it:
1. decodes the file: raw mu-law (.ulaw, .ul, and Asterisk's .pcm, which
   holds raw mu-law too), GSM 06.10 (.gsm, through `ffmpeg`, or a `sox`
   built with GSM support; devenv has ffmpeg), or a mono 8 kHz 16-bit .wav;
2. sets its level: the voiced part (20 ms frames within 30 dB of the
   loudest) to an RMS of -20 dBFS, but never so loud that a peak goes above
   -12 dBFS, the peak level of the tones and CW (speech is never louder
   than them), and never louder than the file itself is when that is
   already loud enough;
3. encodes mu-law and trims silence to 20 ms at each end (the rule
   `phrasebank build` uses).

A phrase with no file is left out of the bank and listed. The node then uses
tones and CW for any announcement that needs it (an announcement is either
spoken entirely or sent as tones and CW, never a mix).

Standard library only, plus ffmpeg (or sox with GSM) for .gsm files.
"""

from __future__ import annotations

import argparse
import math
import shutil
import struct
import subprocess
import sys
import wave
import zlib
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
REPO = TOOLS.parent.parent
WORD_LIST = REPO / "crates" / "asterism-plugin-announce" / "phrases.txt"
sys.path.insert(0, str(TOOLS))
from flash_phrases import check_bank, partition  # noqa: E402

# Phrase name (phrases.txt) -> files to try under sounds/en, without
# extension, first found wins, and what the AllStar file says when that
# differs from the phrase.
MAPPING: dict[str, tuple[list[str], str]] = {
    **{d: ([f"digits/{i}"], "") for i, d in enumerate(
        ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"])},
    "node": (["rpt/node"], ""),
    "connected": (["rpt/connected"], ""),
    "disconnected": (["rpt/remote_disc"], ""),
    "connection_failed": (["rpt/connection_failed"], ""),
    "linked_to": (["rpt/connected-to"], 'says "connected to"'),
    "no_links": ([], ""),
    "monitor": (["rpt/monitor"], ""),
    "transceive": (["rpt/transceive"], ""),
}
EXTENSIONS = (".ulaw", ".ul", ".pcm", ".gsm", ".wav")

RATE = 8_000
TARGET_RMS = 32_767 * 10 ** (-20 / 20)
PEAK_LIMIT = 8_231  # -12 dBFS: the tones' and CW's peak
TRIM_THRESHOLD = 330
TRIM_KEEP = 160
FRAME = 160
VOICED_DB = 30.0

MAGIC = b"ASPB"
VERSION = 1


class BuildError(Exception):
    pass


# -- G.711 mu-law -------------------------------------------------------------


def ulaw_decode_byte(b: int) -> int:
    u = ~b & 0xFF
    exp = (u >> 4) & 7
    mag = (((u & 0x0F) << 3) + 0x84 << exp) - 0x84
    return -mag if u & 0x80 else mag


ULAW_TABLE = [ulaw_decode_byte(b) for b in range(256)]


def ulaw_encode(s: int) -> int:
    sign = 0x80 if s < 0 else 0
    mag = min(abs(s), 32_635) + 0x84
    exp = mag.bit_length() - 8
    mant = (mag >> (exp + 3)) & 0x0F
    return ~(sign | (exp << 4) | mant) & 0xFF


# -- decoding -----------------------------------------------------------------


def find(root: Path, stems: list[str]) -> Path | None:
    for stem in stems:
        for ext in EXTENSIONS:
            p = root / (stem + ext)
            if p.is_file():
                return p
    return None


def decode_gsm(path: Path) -> list[int]:
    """GSM 06.10 through ffmpeg, or sox when its build has GSM support."""
    tools = []
    if shutil.which("ffmpeg"):
        tools.append(["ffmpeg", "-loglevel", "error", "-f", "gsm", "-i", str(path), "-f", "s16le",
                      "-ac", "1", "-ar", str(RATE), "-"])
    if shutil.which("sox"):
        tools.append(["sox", "-t", "gsm", str(path), "-t", "raw", "-e", "signed-integer", "-b", "16",
                      "-c", "1", "-r", str(RATE), "-L", "-"])
    for cmd in tools:
        r = subprocess.run(cmd, capture_output=True)
        if r.returncode == 0 and r.stdout:
            raw = r.stdout
            return list(struct.unpack(f"<{len(raw) // 2}h", raw[: len(raw) // 2 * 2]))
    raise BuildError(f"{path.name} is GSM: install ffmpeg (or a sox with GSM support) to decode it")


def decode(path: Path) -> list[int]:
    ext = path.suffix.lower()
    if ext in (".ulaw", ".ul", ".pcm"):
        return [ULAW_TABLE[b] for b in path.read_bytes()]
    if ext == ".gsm":
        return decode_gsm(path)
    with wave.open(str(path), "rb") as w:
        if (w.getnchannels(), w.getsampwidth(), w.getframerate()) != (1, 2, RATE):
            raise BuildError(f"{path.name}: need mono 16-bit {RATE} Hz WAV")
        raw = w.readframes(w.getnframes())
    return list(struct.unpack(f"<{len(raw) // 2}h", raw))


# -- level and trimming -------------------------------------------------------


def voiced_rms(x: list[int]) -> float:
    frames = [x[i:i + FRAME] for i in range(0, len(x) - FRAME + 1, FRAME)] or [x]
    rms = [math.sqrt(sum(v * v for v in f) / len(f)) for f in frames]
    floor = max(rms) * 10 ** (-VOICED_DB / 20)
    voiced = [r for r in rms if r >= floor]
    return math.sqrt(sum(r * r for r in voiced) / len(voiced))


def level(x: list[int]) -> tuple[bytes, float]:
    """Scaled and mu-law encoded; also the gain in dB."""
    peak = max(1, max(abs(v) for v in x))
    rms = max(1.0, voiced_rms(x))
    gain = min(TARGET_RMS / rms, PEAK_LIMIT / peak)
    return bytes(ulaw_encode(round(v * gain)) for v in x), 20 * math.log10(gain)


def trim(clip: bytes) -> bytes:
    loud = [i for i, b in enumerate(clip) if abs(ULAW_TABLE[b]) > TRIM_THRESHOLD]
    if not loud:
        return b""
    return clip[max(loud[0] - TRIM_KEEP, 0):min(loud[-1] + 1 + TRIM_KEEP, len(clip))]


# -- the bank -----------------------------------------------------------------


def build_bank(clips: dict[int, bytes]) -> bytes:
    """The phrase-bank container (crates/asterism-plugin-announce/src/bank.rs)."""
    index, data = b"", b""
    for ident in sorted(clips):
        index += struct.pack("<HHII", ident, 0, len(data), len(clips[ident]))
        data += clips[ident]
    body = index + data
    head = MAGIC + struct.pack("<HBBHHII", VERSION, 1, 0, len(clips), 0, len(data), zlib.crc32(body))
    return head + body


def read_word_list(path: Path = WORD_LIST) -> list[tuple[int, str, str]]:
    out = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            ident, name, text = line.split(" ", 2)
            out.append((int(ident), name, text.strip()))
    return out


def build(root: Path) -> tuple[dict[int, bytes], list[tuple]]:
    """Clips by phrase id, and one report row per phrase:
    (id, name, text, file or None, note, bytes, gain dB)."""
    if not (root / "digits").is_dir() or not (root / "rpt").is_dir():
        raise BuildError(f"{root} has no digits/ and rpt/: give a copy of sounds/en")
    clips, rows = {}, []
    for ident, name, text in read_word_list():
        stems, note = MAPPING.get(name, ([], ""))
        path = find(root, stems)
        if path is None:
            rows.append((ident, name, text, None, "no AllStar file: tones and CW", 0, 0.0))
            continue
        clip, gain = level(decode(path))
        clip = trim(clip)
        if not clip:
            rows.append((ident, name, text, path.relative_to(root), "silent file: left out", 0, 0.0))
            continue
        clips[ident] = clip
        rows.append((ident, name, text, path.relative_to(root), note, len(clip), gain))
    return clips, rows


def write_listening(path: Path, clips: dict[int, bytes], phrases: list[tuple[int, str, str]]) -> None:
    by_name = {name: clips.get(ident) for ident, name, _ in phrases}
    word, pause, gap = [0] * 320, [0] * 2_400, [0] * 3_200
    pcm: list[int] = []
    groups = [["node", "one", "two", "three", "four", "five", "six"], ["linked_to"],
              ["node", "one", "nine", "nine", "eight", "transceive"]]
    if all(by_name.get(w) for g in groups for w in g):
        for g in groups:
            for w in g:
                pcm += [ULAW_TABLE[b] for b in by_name[w]] + word
            pcm += pause
        pcm += gap
    for ident, _, _ in phrases:
        if ident in clips:
            pcm += [ULAW_TABLE[b] for b in clips[ident]] + gap[:3_200]
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(struct.pack(f"<{len(pcm)}h", *pcm))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--from-asl", type=Path, required=True, metavar="DIR")
    ap.add_argument("--out", type=Path, default=REPO / "target" / "phrases-asl.bin")
    ap.add_argument("--listen", type=Path)
    a = ap.parse_args()
    try:
        clips, rows = build(a.from_asl)
        _, capacity = partition()
        bank = build_bank(clips)
        count, used = check_bank(bank, capacity)
    except (BuildError, OSError, subprocess.CalledProcessError) as e:
        print(f"build_phrases: {e}", file=sys.stderr)
        return 1
    for ident, name, text, path, note, n, gain in rows:
        src = str(path) if path else "-"
        size = f"{n:>6} bytes {n / RATE:4.2f} s  gain {gain:+5.1f} dB" if n else " " * 33
        print(f"{ident:>3} {name:<18} {src:<28} {size}  {note}")
    missing = [r[1] for r in rows if not r[5]]
    a.out.parent.mkdir(parents=True, exist_ok=True)
    a.out.write_bytes(bank)
    print(f"wrote {a.out}: {count} of {len(rows)} phrases, {used} bytes, "
          f"{used * 100 / capacity:.0f}% of the {capacity // 1024} KiB `phrases` partition")
    if missing:
        print(f"not in the bank (announcements needing them use tones and CW): {', '.join(missing)}")
    if a.listen:
        write_listening(a.listen, clips, read_word_list())
        print(f"wrote {a.listen}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
