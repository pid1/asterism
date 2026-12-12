#!/usr/bin/env python3
"""Renders the phrase-bank clips for every phrase in phrases.txt with the
Piper text-to-speech engine, offline, and builds the bank from them.

Voice: `en_US-ljspeech-high` from rhasspy/piper-voices (MIT), trained on the
LJ Speech dataset (public domain), pinned below by repository revision and
SHA-256. Engine: Piper (`piper-tts`, GPL-3.0-or-later, with espeak-ng for
phonemes), installed by exact version and hashes from
tools/requirements-piper.txt into a scratch venv under target/ (gitignored).
It is a build-time tool only: nothing of Piper or espeak-ng is committed,
linked into firmware or the host build, or shipped; the clips contain only
the audio it renders. See voice/NOTICE.

What it does, for each phrase:

1. renders the text as a sentence (with a full stop, so a final consonant
   is released: a bare "eight" ends without its t) at the voice's native
   22 050 Hz. The model's random sampling is seeded (onnxruntime seed
   SEED, set before each phrase's fresh model load), so a run reproduces
   the committed clips byte for byte with the same pinned versions on the
   same platform (floating point may differ slightly elsewhere);
2. resamples to 8 000 Hz with a windowed-sinc low-pass at 3.6 kHz;
3. scales every clip to the same speech level: one gain per clip so that the
   RMS of its voiced 20 ms frames is the same for all clips, at the highest
   level that keeps every clip's peak at or below -12 dBFS, the peak level of
   the tones and CW (so speech is never louder than the fallback);
4. encodes G.711 mu-law and trims leading and trailing silence to 20 ms
   (the same rule as `phrasebank build`, so building again changes nothing);
5. writes voice/clips/<name>.ulaw, then builds voice/phrases.bin with
   `cargo run -p asterism-plugin-announce --example phrasebank -- build`.

Usage:
  generate_clips.py [--out DIR] [--bank FILE] [--listen DIR] [--dry-run]

  --out     where the clips go (default: the crate's voice/clips)
  --bank    the bank to build (default: the crate's voice/phrases.bin)
  --listen  also write listening files there: every phrase at 8 kHz as the
            node plays it, the same at Piper's native rate, and an example
            announcement (not for committing)
  --dry-run list what would be rendered and stop (no install, no download)

Needs Python 3.9 to 3.12 (devenv's), network access the first time (PyPI and
huggingface.co) and cargo for the bank.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import subprocess
import sys
import urllib.request
import wave
from pathlib import Path

CRATE = Path(__file__).resolve().parent.parent
REPO = CRATE.parent.parent
WORD_LIST = CRATE / "phrases.txt"
REQUIREMENTS = Path(__file__).resolve().parent / "requirements-piper.txt"
VOICE_DIR = CRATE / "voice"
VENV = REPO / "target" / "piper-venv"
CACHE = REPO / "target" / "piper-voice"

# The voice, pinned: rhasspy/piper-voices at this revision, these files.
VOICE = "en_US-ljspeech-high"
VOICE_REPO = "rhasspy/piper-voices"
VOICE_REVISION = "5e5cbfd83ff2692b1220d72e3effc4a4a62c6dd7"
VOICE_PATH = "en/en_US/ljspeech/high"
VOICE_FILES = {
    "en_US-ljspeech-high.onnx": "5d4f08ba6a2a48c44592eed3ce56bf85e9de3dd4e20df90541ae68a8310c029a",
    "en_US-ljspeech-high.onnx.json": "7e1f4634af596d83cca997fb7a931ba80b70f8a316a2655ee69c55365e0ace14",
}

# Seed for the model's random sampling (noise in the VITS decoder and
# duration predictor), set before every phrase.
SEED = 1
RATE = 8_000
# Peak level of the tones and CW (asterism-plugin-announce synth::LEVEL):
# 12 dB below full scale. No clip peaks above it.
PEAK_LIMIT = 8_231
# Trimming, as `phrasebank build`: |sample| above 330 (about -40 dBFS) is
# sound; 160 samples (20 ms) of silence are kept at each end.
TRIM_THRESHOLD = 330
TRIM_KEEP = 160
# Frames counted as voiced when measuring a clip's level: 20 ms frames whose
# RMS is within 30 dB of the clip's loudest frame.
FRAME = 160
VOICED_DB = 30.0


def read_word_list(path: Path = WORD_LIST) -> list[tuple[int, str, str]]:
    """(id, name, text) for every phrase, as in phrases.txt."""
    out = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        ident, name, text = line.split(" ", 2)
        out.append((int(ident), name, text.strip()))
    return out


def voice_url(name: str) -> str:
    return f"https://huggingface.co/{VOICE_REPO}/resolve/{VOICE_REVISION}/{VOICE_PATH}/{name}"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def fetch_voice() -> Path:
    """Downloads the pinned voice files once and checks their SHA-256."""
    d = CACHE / VOICE_REVISION
    d.mkdir(parents=True, exist_ok=True)
    for name, want in VOICE_FILES.items():
        p = d / name
        if not p.exists() or sha256(p) != want:
            print(f"downloading {name} ({VOICE_REPO}@{VOICE_REVISION[:12]})")
            tmp = p.with_suffix(p.suffix + ".part")
            urllib.request.urlretrieve(voice_url(name), tmp)
            got = sha256(tmp)
            if got != want:
                tmp.unlink()
                sys.exit(f"{name}: SHA-256 {got} is not the pinned {want}")
            tmp.replace(p)
    return d / f"{VOICE}.onnx"


def ensure_venv() -> Path:
    """The scratch venv with Piper, installed by exact version and hash."""
    py = VENV / "bin" / "python"
    stamp = VENV / "requirements.sha256"
    want = sha256(REQUIREMENTS)
    if py.exists() and stamp.exists() and stamp.read_text() == want:
        return py
    print(f"installing Piper (GPL-3.0-or-later, build-time only) into {VENV.relative_to(REPO)}")
    subprocess.run([sys.executable, "-m", "venv", "--clear", str(VENV)], check=True)
    subprocess.run([str(py), "-m", "pip", "install", "--quiet", "--require-hashes", "--no-deps",
                    "-r", str(REQUIREMENTS)], check=True)
    stamp.write_text(want)
    return py


# -- the part that runs inside the venv (needs numpy and piper) ---------------


def render(model: Path, phrases: list[tuple[int, str, str]], out: Path, listen: Path | None) -> None:
    import numpy as np
    import onnxruntime
    from piper_tts import PiperVoice

    def synth(text: str) -> tuple[np.ndarray, int]:
        onnxruntime.set_seed(SEED)
        v = PiperVoice.load(str(model))  # fresh per phrase: reproducible
        chunks = list(v.synthesize(text + "."))
        audio = np.concatenate([c.audio_int16_array for c in chunks]).astype(np.float64)
        return audio, chunks[0].sample_rate

    def resample(x: np.ndarray, rate_in: int) -> np.ndarray:
        """Windowed-sinc (Kaiser, beta 8.6, 64 input samples each side)
        resampling to RATE, low-pass at 3.6 kHz."""
        n_out = int(len(x) * RATE / rate_in)
        t = np.arange(n_out) * rate_in / RATE
        half = 64
        base = np.floor(t).astype(int)
        taps = np.arange(-half + 1, half + 1)
        idx = base[:, None] + taps[None, :]
        d = t[:, None] - idx
        fc = 3_600 / rate_in
        h = 2 * fc * np.sinc(2 * fc * d) * np.kaiser(2 * half, 8.6)[None, :]
        xs = np.where((idx >= 0) & (idx < len(x)), x[np.clip(idx, 0, len(x) - 1)], 0.0)
        return (xs * h).sum(axis=1)

    def voiced_rms(x: np.ndarray) -> float:
        n = len(x) // FRAME
        frames = x[: n * FRAME].reshape(n, FRAME)
        rms = np.sqrt((frames ** 2).mean(axis=1))
        voiced = rms[rms >= rms.max() * 10 ** (-VOICED_DB / 20)]
        return float(np.sqrt((voiced ** 2).mean()))

    def ulaw_encode(x: np.ndarray) -> bytes:
        """G.711 mu-law (as asterism_core::ulaw::encode)."""
        s = np.clip(np.round(x), -32_768, 32_767).astype(np.int32)
        sign = np.where(s < 0, 0x80, 0)
        mag = np.minimum(np.abs(s), 32_635) + 0x84
        exp = np.floor(np.log2(mag)).astype(np.int32) - 7
        mant = (mag >> (exp + 3)) & 0x0F
        return (~(sign | (exp << 4) | mant) & 0xFF).astype(np.uint8).tobytes()

    def ulaw_decode(b: bytes) -> np.ndarray:
        u = ~np.frombuffer(b, dtype=np.uint8).astype(np.int32) & 0xFF
        exp = (u >> 4) & 7
        mant = u & 0x0F
        mag = ((mant << 3) + 0x84 << exp) - 0x84
        return np.where(u & 0x80, -mag, mag)

    def trim(b: bytes) -> tuple[bytes, int, int]:
        loud = np.nonzero(np.abs(ulaw_decode(b)) > TRIM_THRESHOLD)[0]
        start = max(int(loud[0]) - TRIM_KEEP, 0)
        end = min(int(loud[-1]) + 1 + TRIM_KEEP, len(b))
        return b[start:end], start, end

    rendered = []
    for ident, name, text in phrases:
        native, rate_in = synth(text)
        x8 = resample(native, rate_in)
        rendered.append((ident, name, text, native, rate_in, x8))
        print(f"  {ident:>3} {name:<18} {text!r}: {len(native) / rate_in:.2f} s rendered")

    # One speech level for all clips: the highest that keeps every peak at or
    # below PEAK_LIMIT.
    crest = [np.abs(x8).max() / voiced_rms(x8) for *_, x8 in rendered]
    target = PEAK_LIMIT / max(crest)
    print(f"speech level: voiced RMS {20 * np.log10(target / 32_767):.1f} dBFS in every clip; "
          f"peaks at most {20 * np.log10(PEAK_LIMIT / 32_767):.1f} dBFS (the tones' and CW's peak)")

    out.mkdir(parents=True, exist_ok=True)
    total = 0
    native_parts, clip_parts = [], []
    for ident, name, text, native, rate_in, x8 in rendered:
        gain = target / voiced_rms(x8)
        clip, start, end = trim(ulaw_encode(x8 * gain))
        (out / f"{name}.ulaw").write_bytes(clip)
        total += len(clip)
        clip_parts.append(clip)
        a, b = int(start * rate_in / RATE), int(end * rate_in / RATE)
        native_parts.append((native[a:b] * gain, rate_in))
        print(f"  {ident:>3} {name:<18} {len(clip):>6} bytes ({len(clip) / RATE:.2f} s)")
    print(f"{len(rendered)} clips, {total} bytes ({total / RATE:.1f} s) in {out}")

    if listen:
        listen.mkdir(parents=True, exist_ok=True)

        def write_wav(path: Path, x: np.ndarray, rate: int) -> None:
            with wave.open(str(path), "wb") as w:
                w.setnchannels(1)
                w.setsampwidth(2)
                w.setframerate(rate)
                w.writeframes(np.clip(np.round(x), -32_768, 32_767).astype("<i2").tobytes())

        gap8 = np.zeros(int(0.4 * RATE))
        write_wav(listen / "phrases-8k.wav",
                  np.concatenate([p for c in clip_parts for p in (ulaw_decode(c), gap8)]), RATE)
        nrate = native_parts[0][1]
        gapn = np.zeros(int(0.4 * nrate))
        write_wav(listen / "phrases-native.wav",
                  np.concatenate([p for x, _ in native_parts for p in (x, gapn)]), nrate)
        # "node 1 2 3 4 5 6, linked to, node 1 9 9 8 transceive", with the
        # node's 40 ms word gaps and 300 ms pauses.
        by = {name: ulaw_decode(c) for (_, name, *_), c in zip(rendered, clip_parts)}
        word, pause = np.zeros(int(0.04 * RATE)), np.zeros(int(0.3 * RATE))
        seq = [["node", "one", "two", "three", "four", "five", "six"], ["linked_to"],
               ["node", "one", "nine", "nine", "eight", "transceive"]]
        parts = []
        for group in seq:
            for w in group:
                parts += [by[w], word]
            parts.append(pause)
        write_wav(listen / "example-status-8k.wav", np.concatenate(parts), RATE)
        print(f"listening files in {listen}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--out", type=Path, default=VOICE_DIR / "clips")
    ap.add_argument("--bank", type=Path, default=VOICE_DIR / "phrases.bin")
    ap.add_argument("--listen", type=Path)
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--inside", type=Path, help=argparse.SUPPRESS)  # model path, in the venv
    a = ap.parse_args()
    phrases = read_word_list()

    if a.inside:
        render(a.inside, phrases, a.out.resolve(), a.listen.resolve() if a.listen else None)
        return 0

    print(f"{len(phrases)} phrases, voice {VOICE} ({VOICE_REPO}@{VOICE_REVISION})")
    for ident, name, text in phrases:
        print(f"  {ident:>3} {name:<18} {text!r}")
    if a.dry_run:
        return 0
    py = ensure_venv()
    model = fetch_voice()
    cmd = [str(py), "-W", "ignore::DeprecationWarning", str(Path(__file__).resolve()),
           "--inside", str(model), "--out", str(a.out)]
    if a.listen:
        cmd += ["--listen", str(a.listen)]
    subprocess.run(cmd, check=True, env={**os.environ, "PYTHONNOUSERSITE": "1"})
    subprocess.run(["cargo", "run", "--quiet", "-p", "asterism-plugin-announce", "--example", "phrasebank",
                    "--", "build", str(a.out), str(a.bank)], check=True, cwd=REPO)
    return 0


if __name__ == "__main__":
    sys.exit(main())
