"""AUD-01: how the audio sounds after passing through the DUT (#24).

One client talks, a second one listens, both on the same DUT, so the audio
goes through the talker's jitter buffer, the mixer and the listener's codec.
Runs against ``ASTERISM_DUT`` with a client account (a board), or against a
managed asterism-host when only ``ASTERISM_HOST_BIN`` is set.

What is measured, and why two ways:

- dropouts, by comparing what arrived with what was sent
  (``asterism_conformance.audio.track``): speech altered or concealed, and
  whole frames dropped or inserted. ViSQOL hardly notices these: 10 % of the
  frames silenced still scores above 4.
- distortion and noise, with ViSQOL's MOS-LQO (1 to 5) and with SNR and THD
  of a tone.
- the delay through the DUT, from sending a sample to receiving the packet
  that carries it. Not in it: the 20 ms a talker needs to fill a frame, and
  the listener's own buffer.

The impaired cases (jitter, loss) and the lossy codecs have their own limits:
they show how well the node copes, not that nothing is lost.

ViSQOL runs in its own environment: ``ASTERISM_VISQOL_PYTHON`` is its Python
(``visqol-setup`` makes one). Without it the lossy codecs and the scorer's own
check skip; the μ-law cases still check dropouts and delay, and the tone runs.
"""

from __future__ import annotations

import asyncio
import json
import os
import random
import statistics
import subprocess
from dataclasses import dataclass
from pathlib import Path

import pytest

from asterism_conformance import audio
from asterism_conformance.dut import DUT_NODE, LINK_CLIENT, LINK_CLIENT_NOCMD
from asterism_conformance.iax2 import (
    AdpcmState,
    GsmDecoder,
    MediaFormat,
    tone_samples,
    ulaw_decode,
    ulaw_encode,
)
from asterism_conformance.peer import CallOptions, ScriptedPeer

pytestmark = pytest.mark.asyncio

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "corpus"
SCORER = ROOT / "visqol" / "score.py"
SENTENCES = ("bdl_a0001", "slt_a0002", "rms_a0003", "clb_a0004")
TONE_HZ = 1004  # not 1000: that repeats every 8 samples, so quantising noise falls on harmonics
SEED = 24


@dataclass(frozen=True)
class Case:
    name: str
    codec: int = MediaFormat.ULAW  # what the listener asks for
    jitter_ms: int = 0  # each frame is sent up to this late
    loss: float = 0.0  # share of frames never sent
    min_mos: float = 4.4
    max_altered: float = 1.0  # share of speech; 1.0: not checked
    max_slips: int | None = None


CASES = (
    # Untouched audio scores 4.7. Measured 2026-12-21 on the host and an E290:
    # clean 4.73, jitter 4.58 to 4.74, loss 4.50 to 4.57, ADPCM 3.45 to 3.49
    # (3.49 is the codec alone), GSM 4.44 to 4.46.
    Case("clean", min_mos=4.4, max_altered=0.01, max_slips=4),
    Case("jitter", jitter_ms=40, min_mos=4.2, max_altered=0.03),
    Case("loss", loss=0.03, min_mos=4.0, max_altered=0.06),
    Case("adpcm", codec=MediaFormat.ADPCM, min_mos=3.1),
    Case("gsm", codec=MediaFormat.GSM, min_mos=4.0),
)
MAX_DELAY_MS = 250


def speech() -> list[int]:
    """The corpus as one stream, half a second of silence after each sentence,
    as μ-law carries it."""
    pcm: list[int] = []
    for name in SENTENCES:
        pcm += audio.read_wav(CORPUS / f"{name}.wav") + [0] * (audio.RATE // 2)
    pcm += [0] * (-len(pcm) % audio.FRAME)
    return ulaw_decode(ulaw_encode(pcm))


@dataclass
class Target:
    addr: tuple[str, int]
    node: str
    talker: tuple[str, str]
    listener: tuple[str, str]


@pytest.fixture
def target(request, creds) -> Target:
    if os.environ.get("ASTERISM_DUT"):
        if creds.auth == "none" or not (creds.user and creds.secret):
            pytest.skip("needs a client account (ASTERISM_DUT_USER / ASTERISM_DUT_SECRET)")
        me = (creds.user, creds.secret)
        return Target(request.getfixturevalue("dut"), creds.node, me, me)
    d = request.getfixturevalue("make_dut")()
    return Target(d.addr, DUT_NODE, LINK_CLIENT, LINK_CLIENT_NOCMD)


async def _connect(peer: ScriptedPeer, t: Target, who: tuple[str, str], codec: int = MediaFormat.ULAW):
    call, res = await peer.call(t.addr, CallOptions(
        called_number=t.node, username=who[0], secret=who[1], capability=codec, format=codec), timeout=10)
    assert res.outcome == "accepted", f"not accepted: {res.outcome} {res.detail}"
    assert await call.wait_answered(10), "no ANSWER"
    return call


async def _send(call, pcm: list[int], jitter_ms: int, loss: float, rng: random.Random) -> float:
    """Sends ``pcm`` in real time; returns the loop time its first sample left."""
    data = ulaw_encode(pcm)
    frames = [data[i:i + audio.FRAME] for i in range(0, len(data), audio.FRAME)]
    loop = asyncio.get_running_loop()
    base = call.ts_now() // 20 * 20 + 40
    start = loop.time() + 0.040
    plan = []
    for i, f in enumerate(frames):
        # The first frame is always sent, on time: a full frame that the rest hang on.
        if i and rng.random() < loss:
            continue
        late = rng.uniform(0, jitter_ms) / 1000 if i else 0.0
        plan.append((start + i * 0.020 + late, base + i * 20, f))
    for at, ts, f in sorted(plan):
        delay = at - loop.time()
        if delay > 0:
            await asyncio.sleep(delay)
        assert not call.is_down, f"talker's call went down: {call.end_reason}"
        call.send_voice(f, ts=ts)
    return start


def _received(call, codec: int) -> tuple[list[int], dict[int, float], int]:
    """(samples placed by timestamp, arrival time by timestamp, first timestamp)"""
    frames: dict[int, tuple[bytes, float]] = {}
    for (ts, p), at in zip(call.rx_audio, call.rx_audio_at):
        frames.setdefault(ts, (p, at))
    assert frames, "the listener received no audio"
    dec = {MediaFormat.ULAW: lambda: ulaw_decode, MediaFormat.ADPCM: lambda: AdpcmState().decode,
           MediaFormat.GSM: lambda: GsmDecoder().decode}[codec]()
    t0 = min(frames)
    out = [0] * ((max(frames) - t0) * 8 + audio.FRAME)
    for ts in sorted(frames):
        pcm = dec(frames[ts][0])
        off = (ts - t0) * 8
        out[off:off + len(pcm)] = pcm
    return out, {ts: at for ts, (_, at) in frames.items()}, t0


async def _through(t: Target, pcm: list[int], case: Case):
    """Plays ``pcm`` through the DUT. No packet trace: writing one would disturb the timing."""
    peer = ScriptedPeer(host=os.environ.get("ASTERISM_BIND", "0.0.0.0"), name="aud01")
    await peer.start()
    try:
        listener = await _connect(peer, t, t.listener, case.codec)
        await asyncio.sleep(0.3)
        talker = await _connect(peer, t, t.talker)
        await asyncio.sleep(0.5)
        listener.rx_audio.clear()
        listener.rx_audio_at.clear()
        start = await _send(talker, pcm, case.jitter_ms, case.loss, random.Random(SEED))
        await asyncio.sleep(1.0)
        got, arrivals, t0 = _received(listener, case.codec)
        await talker.hangup()
        await listener.hangup()
        return got, arrivals, t0, start
    finally:
        await peer.close()


def _delays(tr: audio.Track, arrivals: dict[int, float], t0: int, start: float, end: int) -> list[float]:
    out = []
    for ts, at in arrivals.items():
        pos = (ts - t0) * 8
        lag = tr.lag_at(pos)
        if lag is not None and 0 <= pos - lag < end:
            out.append((at - start - (pos - lag) / audio.RATE) * 1000)
    return sorted(out)


def _score(pairs: list[tuple[Path, Path]]) -> list[float] | None:
    py = os.environ.get("ASTERISM_VISQOL_PYTHON")
    if not py:
        return None
    r = subprocess.run([py, str(SCORER), *(str(p) for pair in pairs for p in pair)],
                       capture_output=True, text=True, timeout=300)
    assert r.returncode == 0, f"ViSQOL failed: {r.stderr[-800:]}"
    return json.loads(r.stdout.strip().splitlines()[-1])


@pytest.mark.scenario("AUD-01")
@pytest.mark.parametrize("case", CASES, ids=lambda c: c.name)
async def test_AUD_01_speech(target, case, details, scenario_trace):
    ref = speech()
    got, arrivals, t0, start = await _through(target, ref, case)
    base = scenario_trace.jsonl_path
    ref_wav = audio.write_wav(base.with_name(f"{base.stem}-sent.wav"), ref)
    got_wav = audio.write_wav(base.with_name(f"{base.stem}-received.wav"), got)
    details.update(case=case.name, received_wav=str(got_wav))
    problems = []

    if case.codec == MediaFormat.ULAW:  # a lossy codec changes every block: nothing to match
        tr = audio.track(ref, got)
        assert tr.lags, "the received audio does not match what was sent"
        delays = _delays(tr, arrivals, t0, start, len(ref))
        details.update(speech_ms=tr.speech_ms, altered_ms=tr.altered_ms, slips_ms=tr.slips,
                       delay_ms={"median": round(statistics.median(delays), 1), "max": round(delays[-1], 1)})
        if tr.altered_share > case.max_altered:
            problems.append(f"{tr.altered_share:.1%} of the speech altered (limit {case.max_altered:.0%})")
        if case.max_slips is not None and len(tr.slips) > case.max_slips:
            problems.append(f"{len(tr.slips)} frames dropped or inserted (limit {case.max_slips})")
        if statistics.median(delays) > MAX_DELAY_MS:
            problems.append(f"median delay {statistics.median(delays):.0f} ms (limit {MAX_DELAY_MS})")

    scores = await asyncio.to_thread(_score, [(ref_wav, got_wav)])
    if scores:
        details["mos_lqo"] = scores[0]
        if scores[0] < case.min_mos:
            problems.append(f"MOS-LQO {scores[0]:.2f} (limit {case.min_mos})")
    assert not problems, "; ".join(problems)
    if scores is None and case.codec != MediaFormat.ULAW:
        pytest.skip("ASTERISM_VISQOL_PYTHON is not set: a lossy codec needs a speech score")


@pytest.mark.scenario("AUD-01")
async def test_AUD_01_scorer_control(details, tmp_path):
    """The scorer itself: untouched speech scores high and noisy speech low."""
    ref, rng = speech(), random.Random(SEED)
    noise = audio.rms(ref) / 10  # 20 dB down
    a = audio.write_wav(tmp_path / "ref.wav", ref)
    b = audio.write_wav(tmp_path / "noisy.wav", [round(v + rng.gauss(0, noise)) for v in ref])
    scores = await asyncio.to_thread(_score, [(a, a), (a, b)])
    if scores is None:
        pytest.skip("ASTERISM_VISQOL_PYTHON is not set")
    details.update(untouched=scores[0], noise_20db=scores[1])
    assert scores[0] > 4.5 and scores[1] < 3.0, scores


@pytest.mark.scenario("AUD-01")
async def test_AUD_01_tone(target, details):
    pcm = tone_samples(TONE_HZ, 5 * audio.RATE, amplitude=8000)
    got, _, _, _ = await _through(target, pcm, Case("tone"))
    # The middle second and a half: past the start of the spurt.
    mid = got[2 * audio.RATE:2 * audio.RATE + 12000]
    q, sent = audio.tone_quality(mid, TONE_HZ), audio.tone_quality(ulaw_decode(ulaw_encode(pcm[:12000])), TONE_HZ)
    details.update(snr_db=round(q.snr_db, 1), thd_db=round(q.thd_db, 1), level_dbfs=round(q.level_dbfs, 2),
                   sent_snr_db=round(sent.snr_db, 1), sent_thd_db=round(sent.thd_db, 1))
    assert q.snr_db >= 35, f"SNR {q.snr_db:.1f} dB (limit 35; μ-law alone gives {sent.snr_db:.1f})"
    assert q.thd_db <= -40, f"THD {q.thd_db:.1f} dB (limit -40)"
    assert abs(q.level_dbfs - sent.level_dbfs) < 0.1, "the level changed"
