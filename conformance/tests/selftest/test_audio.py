"""AUD-01's measurements find faults put in on purpose, and its corpus is intact."""

from __future__ import annotations

import hashlib
import random
from pathlib import Path

import pytest

from asterism_conformance import audio
from asterism_conformance.iax2 import tone_samples, ulaw_decode, ulaw_encode

CORPUS = Path(__file__).resolve().parents[2] / "corpus"
SHA256 = {
    "bdl_a0001.wav": "04c30cbae5a7527a051d38556d1c553738964eb7b133e4b66a9c31dd37eaf0e1",
    "slt_a0002.wav": "3d66575a0b7fee7b1598f6d7ba0407ff0eb6f9142a3aaf7296054ec3cfbfe449",
    "rms_a0003.wav": "d2e368b2a95484a87df8cc5e3c1ff46bcc532230eb450587d24048999777ad60",
    "clb_a0004.wav": "d75bbec8e6bb31a4adfc50fbd2c5ab6c8661ebca3825d44810363abc04188005",
}
F = audio.FRAME


@pytest.fixture(scope="module")
def ref() -> list[int]:
    pcm = audio.read_wav(CORPUS / "slt_a0002.wav") + audio.read_wav(CORPUS / "rms_a0003.wav")
    return ulaw_decode(ulaw_encode(pcm[: len(pcm) // F * F]))


def loud(ref: list[int], after: int) -> int:
    """A frame start past ``after`` with speech in it and around it."""
    return next(i for i in range(after // F * F, len(ref), F)
                if all(audio.rms(ref[j:j + 80]) > 800 for j in range(i - F, i + 3 * F, 80)))


def test_corpus_files():
    """Only the listed files (with their licence), unchanged."""
    assert {f.name for f in CORPUS.iterdir()} == {*SHA256, "COPYING", "README.md"}
    for name, want in SHA256.items():
        assert hashlib.sha256((CORPUS / name).read_bytes()).hexdigest() == want, name
    assert "Permission to use, copy, modify" in (CORPUS / "COPYING").read_text()


@pytest.mark.parametrize("delay", [0, 30, 1230])
def test_untouched_audio(ref, delay):
    tr = audio.track(ref, [0] * delay + ref)
    assert tr.lags == [(0, delay)] and tr.altered_ms == 0 and tr.speech_ms > 3000


def test_dropped_and_inserted_frames(ref):
    a, b = loud(ref, 8000), loud(ref, 30000)
    got = [0] * 500 + ref[:a] + ref[a + F:b] + ref[b - F:b] + ref[b:]
    tr = audio.track(ref, got)
    assert tr.slips == [-20, 20]
    assert tr.altered_ms <= 40


def test_silenced_and_repeated_frames(ref):
    a, b = loud(ref, 8000), loud(ref, 30000)
    got = list(ref)
    got[a:a + F] = [0] * F
    got[b:b + F] = ref[b - F:b]
    tr = audio.track(ref, got)
    # A repeated frame also reads as a step back and forth.
    assert tr.lag_at(len(got)) == 0
    assert 20 <= tr.altered_ms <= 40


def test_noise_is_altered_audio(ref):
    rng = random.Random(1)
    tr = audio.track(ref, [v + int(rng.gauss(0, 600)) for v in ref])
    assert not tr.lags or tr.altered_share > 0.3


def test_other_audio_does_not_match(ref):
    assert audio.track(ref, ref[::-1]).altered_share > 0.5


def test_tone_quality():
    t = tone_samples(1004, 12000, amplitude=8000)
    clean = audio.tone_quality(ulaw_decode(ulaw_encode(t)), 1004)
    assert 36 < clean.snr_db < 42 and clean.thd_db < -45
    assert abs(clean.level_dbfs - (-12.25)) < 0.05
    clipped = audio.tone_quality([max(-5000, min(5000, v)) for v in t], 1004)
    assert clipped.thd_db > -25
    gap = list(t)
    gap[6000:6160] = [0] * 160
    assert audio.tone_quality(gap, 1004).snr_db < 25
