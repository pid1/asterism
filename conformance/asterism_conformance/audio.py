"""Audio measurements for AUD-01, standard library only.

What a listener received is compared with what the talker sent:

- ``track``: walks the received audio in 10 ms blocks and finds, for each
  block with speech in it, where in the reference it came from. A node that
  plays every frame gives one constant lag. A dropped or inserted 20 ms frame
  is a *slip* (the lag changes by 20 ms); concealed, cross-faded or otherwise
  changed audio matches nowhere and is *altered*.
- ``tone_quality``: SNR and harmonic distortion of a steady tone.

An objective speech score (ViSQOL, see ``conformance/visqol``) hardly reacts
to dropouts, so AUD-01 needs both.
"""

from __future__ import annotations

import math
import struct
import wave
from dataclasses import dataclass, field
from pathlib import Path

RATE = 8000
FRAME = 160  # 20 ms
BLOCK = 80  # 10 ms
#: A reference block quieter than this (RMS) is a pause: nothing to match.
QUIET_RMS = 150.0
#: A block matches when its error is this far below its signal.
MATCH_DB = 20.0


def read_wav(path: str | Path) -> list[int]:
    with wave.open(str(path), "rb") as w:
        if (w.getnchannels(), w.getsampwidth(), w.getframerate()) != (1, 2, RATE):
            raise ValueError(f"{path}: need 16-bit mono at {RATE} Hz")
        n = w.getnframes()
        return list(struct.unpack(f"<{n}h", w.readframes(n)))


def write_wav(path: str | Path, pcm: list[int]) -> Path:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(struct.pack(f"<{len(pcm)}h", *pcm))
    return path


def rms(x: list[int]) -> float:
    return math.sqrt(sum(v * v for v in x) / len(x)) if x else 0.0


def _error_ratio(ref: list[int], got: list[int], at: int, pos: int, n: int) -> float:
    """Error energy over reference energy for got[pos:pos+n] against ref[at:]."""
    e = s = 0
    for a, b in zip(ref[at:at + n], got[pos:pos + n]):
        e += (a - b) * (a - b)
        s += a * a
    return e / s if s else math.inf


def find_lag(ref: list[int], got: list[int], max_lag: int, min_match: float = 0.5) -> int | None:
    """The lag (samples ``got`` trails ``ref``) that fits the start of the audio:
    tries each lag on a loud stretch of the reference. None when none fits."""
    n = 4 * FRAME
    starts = [i for i in range(0, max(1, len(ref) - n), FRAME) if rms(ref[i:i + n]) > 4 * QUIET_RMS]
    for at in starts[:40:4]:
        seg = ref[at:at + n:4]
        energy = sum(v * v for v in seg)
        best, best_lag = math.inf, None
        for lag in range(-FRAME, max_lag + 1):
            pos = at + lag
            if pos < 0 or pos + n > len(got):
                continue
            e = 0
            for a, b in zip(seg, got[pos:pos + n:4]):
                e += (a - b) * (a - b)
                if e >= best:
                    break
            if e < best:
                best, best_lag = e, lag
        if best_lag is not None and best < (1 - min_match) * energy:
            return best_lag
    return None


@dataclass
class Track:
    """Result of :func:`track`; times in ms."""

    speech_ms: int = 0  # speech blocks checked
    altered_ms: int = 0  # of those, matching nothing sent (concealment, fades, codec noise)
    lags: list[tuple[int, int]] = field(default_factory=list)  # (received sample, lag) at each change

    @property
    def slips(self) -> list[int]:
        """Changes of lag in ms: +20 is a frame inserted, -20 one dropped."""
        return [(b - a) * 1000 // RATE for (_, a), (_, b) in zip(self.lags, self.lags[1:])]

    @property
    def altered_share(self) -> float:
        return self.altered_ms / self.speech_ms if self.speech_ms else 1.0

    def lag_at(self, pos: int) -> int | None:
        got = None
        for p, lag in self.lags:
            if p > pos:
                break
            got = lag
        return got if got is not None else (self.lags[0][1] if self.lags else None)


def track(ref: list[int], got: list[int], max_lag_ms: int = 800, max_slip_ms: int = 300) -> Track:
    out = Track()
    lag = find_lag(ref, got, max_lag_ms * RATE // 1000)
    if lag is None:
        return out
    out.lags.append((0, lag))
    limit = 10 ** (-MATCH_DB / 10)
    steps = max_slip_ms // 20
    # Frame slips, nearest first.
    tries = [d * FRAME for k in range(1, steps + 1) for d in (k, -k)]
    pos = 0
    while pos + BLOCK <= len(got):
        at = pos - lag
        if at + BLOCK > len(ref):
            break
        if at < 0 or rms(ref[at:at + BLOCK]) < QUIET_RMS:
            pos += BLOCK
            continue
        out.speech_ms += BLOCK * 1000 // RATE
        if _error_ratio(ref, got, at, pos, BLOCK) > limit:
            # Moved? Ask for a longer match than one block, so that a chance
            # likeness (a steady vowel) is not taken for a slip.
            for d in tries:
                a = pos - (lag + d)
                if a < 0 or a + 2 * BLOCK > len(ref) or pos + 2 * BLOCK > len(got):
                    continue
                if rms(ref[a:a + 2 * BLOCK]) >= QUIET_RMS and _error_ratio(ref, got, a, pos, 2 * BLOCK) <= limit:
                    lag += d
                    out.lags.append((pos, lag))
                    break
            else:
                out.altered_ms += BLOCK * 1000 // RATE
        pos += BLOCK
    return out


def _fit(x: list[int], freq: float) -> tuple[float, float]:
    """Least-squares cosine and sine amplitudes of ``freq`` in ``x``."""
    w = 2 * math.pi * freq / RATE
    cc = ss = cs = xc = xs = 0.0
    for i, v in enumerate(x):
        c, s = math.cos(w * i), math.sin(w * i)
        cc += c * c
        ss += s * s
        cs += c * s
        xc += v * c
        xs += v * s
    det = cc * ss - cs * cs
    return (xc * ss - xs * cs) / det, (xs * cc - xc * cs) / det


@dataclass
class ToneQuality:
    level_dbfs: float
    snr_db: float  # tone over everything else, harmonics included (SINAD)
    thd_db: float  # harmonics below 4 kHz, relative to the tone


def tone_quality(x: list[int], freq: float) -> ToneQuality:
    a, b = _fit(x, freq)
    w = 2 * math.pi * freq / RATE
    signal = (a * a + b * b) / 2
    rest = sum((v - a * math.cos(w * i) - b * math.sin(w * i)) ** 2 for i, v in enumerate(x)) / len(x)
    harm = 0.0
    k = 2
    while k * freq < RATE / 2:
        ha, hb = _fit(x, k * freq)
        harm += (ha * ha + hb * hb) / 2
        k += 1
    db = lambda r: 10 * math.log10(r) if r > 0 else -math.inf  # noqa: E731
    return ToneQuality(level_dbfs=db(signal / (32768 ** 2 / 2)),
                       snr_db=db(signal / rest) if rest else math.inf,
                       thd_db=db(harm / signal) if signal else math.inf)
