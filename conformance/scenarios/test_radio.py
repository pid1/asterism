"""Radio port scenarios (TOT-01, ID-01, DTM-01) against a managed
asterism-host with a simulated radio (`[radio]` in its configuration): no
radio, no ASL3 VM. Everything skips when ASTERISM_HOST_BIN is unset.

The simulated port records every PTT edge with the node's time and the
transmitted audio, and takes receive audio from files the harness writes.
Scenarios that need minutes of transmit time start the DUT with
``--sim-clock``: its clock moves only when the harness sends ``advance``, so
a 30-minute ID scenario runs in seconds. Bridge traffic for the radio to
transmit comes from the host's test leg (``talk <ms>``: a 1 kHz tone at
-16 dBFS), which runs on the same clock.

Pass criteria are checked on the PTT edges and audio the port recorded
(``radio status``, ``radio dump-tx``) and on the events the DUT prints; the
CW ID is decoded here from the transmitted audio. The DUT's callsign is the
placeholder N0CALL.
"""

from __future__ import annotations

import asyncio
import math
import random
import re
import struct
from pathlib import Path

import pytest

from asterism_conformance.dut import LINK_CLIENT_NOCMD
from asterism_conformance.iax2 import AdpcmState, FrameType, FullFrame, GsmDecoder

from test_announce import link_in, PEER_NODE
from test_links import client_call, dut_packets, flushed

pytestmark = pytest.mark.asyncio

CALLSIGN = "N0CALL"
RATE = 8000
CAPTURES = Path(__file__).resolve().parents[1] / "captures" / "asl3"
ALL_DIGITS = "123A456B789C*0#D"


def _port(offset: int) -> int:
    import os

    return int(os.environ.get("ASTERISM_DUT_PORT", "4570")) + offset


def radio_dut(make_dut, offset: int, sim_clock: bool = True, **radio):
    radio.setdefault("callsign", CALLSIGN)
    radio = {k: v for k, v in radio.items() if v is not None}
    return make_dut(radio=radio, sim_clock=sim_clock, port=_port(offset))


def events(dut, kind: str) -> list[dict]:
    """``event radio <kind> ... at=<ms>`` lines as dicts (with ``at`` and any
    ``key=value`` fields)."""
    out = []
    for line in dut.lines:
        if not line.startswith(f"event radio {kind}"):
            continue
        d: dict = {"line": line}
        for k, v in re.findall(r"(\w+)=(\S+)", line):
            d[k] = int(v) if v.isdigit() else v
        out.append(d)
    return out


def ptt_intervals(edges: list[list[int]]) -> list[tuple[int, int | None]]:
    """[(on_ms, off_ms or None)] from the port's recorded edges."""
    out: list[tuple[int, int | None]] = []
    on = None
    for t, state in edges:
        if state and on is None:
            on = t
        elif not state and on is not None:
            out.append((on, t))
            on = None
    if on is not None:
        out.append((on, None))
    return out


def write_raw(path: Path, samples: list[int]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(struct.pack(f"<{len(samples)}h", *(max(-32768, min(32767, int(v))) for v in samples)))
    return path


def read_raw(path: Path) -> list[int]:
    data = Path(path).read_bytes()
    return list(struct.unpack(f"<{len(data) // 2}h", data))


# ---------------------------------------------------------------------------
# TOT-01
# ---------------------------------------------------------------------------


@pytest.mark.scenario("TOT-01")
async def test_TOT_01_timeout_timer(make_dut, details, scenario_trace):
    """Bridge audio keeps the radio transmitting for 250 s: PTT drops at
    180 s +- 0.5 s and stays down while the audio goes on; after the audio
    stops it rearms, sends the timeout tone, and the next audio keys again.
    PTT is off from the start. A shorter configured timeout is obeyed."""
    dut = radio_dut(make_dut, 0)
    st = await dut.radio_status()
    details["at_start"] = {"ptt": st["ptt"], "edges": st["edges"]}
    assert not st["ptt"] and not any(on for _, on in st["edges"]), "PTT on at start"
    await dut.advance(1000)
    st = await dut.radio_status()
    assert st["edges"] == [[20, 0]], f"expected one PTT-off at the first tick: {st['edges']}"

    await dut.request("talk 250000", r"^ok talk")
    await dut.advance(250_000)
    st = await dut.radio_status()
    iv = ptt_intervals(st["edges"])
    details["edges_during_talk"] = st["edges"]
    assert len(iv) == 1 and iv[0][1] is not None, f"PTT did not drop once: {st['edges']}"
    held_s = (iv[0][1] - iv[0][0]) / 1000
    details["ptt_held_s"] = held_s
    assert abs(held_s - 180.0) <= 0.5, f"PTT dropped after {held_s} s"
    assert st["timed_out"], "not timed out while the audio continues"
    assert len(events(dut, "timeout")) == 1

    # The audio stops (at 251 s): rearm, then the timeout tone.
    await dut.request("radio clear-tx", r"^ok clear-tx")
    await dut.advance(20_000)
    st = await dut.radio_status()
    iv = ptt_intervals(st["edges"])
    rearmed = events(dut, "rearmed")
    details["rearmed"] = [e["at"] for e in rearmed]
    details["after_stop"] = st["edges"]
    assert not st["timed_out"] and len(rearmed) == 1
    assert len(iv) >= 2 and iv[1][0] >= 251_000, f"keyed before the audio stopped: {iv}"
    dump = Path(scenario_trace.jsonl_path).with_suffix(".tot-tx.raw")
    await dut.request(f"radio dump-tx {dump}", r"^ok dump-tx")
    tone = read_raw(dump)
    peak = max((abs(v) for v in tone), default=0)
    details["timeout_tone_peak"] = peak
    assert peak > 1000, "no timeout tone after rearming"

    # Rearmed: new audio keys at once, and a short over is not cut.
    before = len(iv)
    await dut.request("talk 10000", r"^ok talk")
    await dut.advance(12_000)
    st = await dut.radio_status()
    iv = ptt_intervals(st["edges"])
    details["after_rearm"] = iv[before:]
    new = [i for i in iv[before:] if i[1] is not None and i[1] - i[0] >= 10_000]
    assert new, f"audio after rearming did not key a full over: {iv}"
    assert st["tx_frames_ptt_off"] == 0
    dut.stop()

    # Configurable: a 60 s timer drops at 60 s.
    dut = radio_dut(make_dut, 1, timeout_ms=60_000)
    await dut.request("talk 90000", r"^ok talk")
    await dut.advance(90_000)
    iv = ptt_intervals((await dut.radio_status())["edges"])
    details["timeout_60s"] = iv
    assert iv and iv[0][1] is not None and abs((iv[0][1] - iv[0][0]) - 60_000) <= 500, iv


# ---------------------------------------------------------------------------
# ID-01
# ---------------------------------------------------------------------------

MORSE = {
    "A": ".-", "B": "-...", "C": "-.-.", "D": "-..", "E": ".", "F": "..-.", "G": "--.", "H": "....",
    "I": "..", "J": ".---", "K": "-.-", "L": ".-..", "M": "--", "N": "-.", "O": "---", "P": ".--.",
    "Q": "--.-", "R": ".-.", "S": "...", "T": "-", "U": "..-", "V": "...-", "W": ".--", "X": "-..-",
    "Y": "-.--", "Z": "--..", "0": "-----", "1": ".----", "2": "..---", "3": "...--", "4": "....-",
    "5": ".....", "6": "-....", "7": "--...", "8": "---..", "9": "----.", "/": "-..-.",
}


def decode_cw(x: list[int]) -> dict:
    """Decodes keyed audio: on/off from a 1 ms envelope, the unit from the
    shortest element, dots and dashes, character gaps. Returns the text, the
    unit (ms), the tone frequency and the peak level (dBFS)."""
    env = [max(abs(v) for v in x[i:i + 8]) for i in range(0, len(x) - 7, 8)]
    peak = max(env, default=0)
    if peak == 0:
        return {"text": "", "unit_ms": None, "freq_hz": None, "peak_dbfs": None}
    on = [e > peak / 4 for e in env]
    runs: list[tuple[bool, int, int]] = []  # (on, start_ms, length_ms)
    for i, v in enumerate(on):
        if runs and runs[-1][0] == v:
            runs[-1] = (v, runs[-1][1], runs[-1][2] + 1)
        else:
            runs.append((v, i, 1))
    marks = [r for r in runs if r[0]]
    unit = min(r[2] for r in marks)
    text, code = "", ""
    prev_end = None
    rev = {v: k for k, v in MORSE.items()}
    for _, start, length in marks:
        if prev_end is not None and (start - prev_end) > 2 * unit:
            text += rev.get(code, "?")
            code = ""
        code += "-" if length > 2 * unit else "."
        prev_end = start + length
    text += rev.get(code, "?")
    longest = max(marks, key=lambda r: r[2])
    seg = x[longest[1] * 8:(longest[1] + longest[2]) * 8]
    ups = [i for i in range(1, len(seg)) if seg[i - 1] < 0 <= seg[i]]
    freq = (len(ups) - 1) * RATE / (ups[-1] - ups[0]) if len(ups) > 2 else None
    return {"text": text, "unit_ms": unit, "freq_hz": freq,
            "peak_dbfs": round(20 * math.log10(max(abs(v) for v in x) / 32767), 1)}


# (start_ms, length_ms) of each over the test leg sends, chosen so that the
# ID comes every way it can: an over ending inside the polite window, a long
# exchange the cycle ends in the middle of, and silence after the last over.
OVERS = [
    (1_000, 30_000),
    (100_000, 60_000),
    (300_000, 170_000),
    (520_000, 8_000),     # ends 13 s before the cycle's 541 s: polite ID
    (600_000, 170_000),
    (775_000, 170_000),
    (950_000, 150_000),    # ends 40 s before the cycle's end: no polite ID
    (1_105_000, 170_000),  # the cycle from 600 s ends at 1140 s: ID over it
]
END_MS = 2_100_000


@pytest.mark.scenario("ID-01")
async def test_ID_01_station_id_cadence(make_dut, details, scenario_trace):
    """Overs over 25 minutes (each under the timeout): an ID starts within
    600 s of every moment of transmit activity, and one follows the last
    over; IDs come at the tail of an over (polite), over traffic and on an
    idle channel; the idle ID is the callsign in CW at about 20 WPM on
    800 Hz, below the voice level; no ID without activity. Without a
    callsign nothing is transmitted at all."""
    dut = radio_dut(make_dut, 2)
    now = 0
    for start, length in OVERS:
        now = await dut.advance(start - now)
        await dut.request(f"talk {length}", r"^ok talk")
    last_end = OVERS[-1][0] + OVERS[-1][1]
    now = await dut.advance(last_end + 1_000 - now)
    await dut.request("radio clear-tx", r"^ok clear-tx")
    now = await dut.advance(END_MS - now)
    st = await dut.radio_status()
    ids = events(dut, "id start")
    details["ids"] = [(e["at"], e["kind"]) for e in ids]
    details["ptt"] = ptt_intervals(st["edges"])
    assert not any(e for e in events(dut, "timeout")), "an over timed out; the schedule is wrong"
    starts = [e["at"] for e in ids]

    # Every moment of activity (every second of every over) is followed by an
    # ID within 600 s.
    worst = 0
    for start, length in OVERS:
        for t in range(start, start + length, 1000):
            nxt = [s for s in starts if s > t]
            assert nxt, f"no ID after activity at {t} ms"
            worst = max(worst, nxt[0] - t)
    details["longest_activity_to_id_s"] = worst / 1000
    assert worst <= 600_000, f"{worst / 1000} s from activity to an ID"
    # And at the end: an ID after the last over, and then silence.
    assert starts[-1] > last_end, "no ID after the last over"
    kinds = {e["kind"] for e in ids}
    assert {"polite", "over-traffic", "idle"} <= kinds, f"ID kinds seen: {kinds}"
    final_on, final_off = ptt_intervals(st["edges"])[-1]
    assert final_on == starts[-1] and final_off is not None and final_off - final_on < 10_000, \
        "the last transmission is not the ID alone"
    idle_after = END_MS - final_off
    details["silent_after_final_id_s"] = idle_after / 1000
    assert idle_after > 300_000 and not st["ptt"]

    # The idle ID's audio.
    dump = Path(scenario_trace.jsonl_path).with_suffix(".id-tx.raw")
    await dut.request(f"radio dump-tx {dump}", r"^ok dump-tx")
    cw = decode_cw(read_raw(dump))
    details["final_id_cw"] = cw
    assert cw["text"] == CALLSIGN, f"ID decodes as {cw['text']!r}"
    assert 54 <= cw["unit_ms"] <= 66, f"unit {cw['unit_ms']} ms (20 WPM is 60 ms)"
    assert cw["freq_hz"] and abs(cw["freq_hz"] - 800) < 10
    # The test leg's voice stand-in peaks at -16 dBFS; the ID sits below it.
    assert -23 <= cw["peak_dbfs"] < -16, f"ID peak {cw['peak_dbfs']} dBFS"
    assert st["tx_frames_ptt_off"] == 0
    dut.stop()

    # No callsign: transmitting is refused.
    dut = radio_dut(make_dut, 3, callsign=None)
    st = await dut.radio_status()
    assert not st["can_transmit"]
    await dut.request("talk 5000", r"^ok talk")
    await dut.advance(700_000)
    st = await dut.radio_status()
    details["no_callsign"] = {"edges": st["edges"], "refused": len(events(dut, "transmit refused"))}
    assert not any(on for _, on in st["edges"]) and st["tx_frames"] == 0, "transmitted without a callsign"
    assert events(dut, "transmit refused"), "no refusal reported"


# ---------------------------------------------------------------------------
# DTM-01
# ---------------------------------------------------------------------------

ROWS = (697, 770, 852, 941)
COLS = (1209, 1336, 1477, 1633)
KEYS = ("123A", "456B", "789C", "*0#D")


def dtmf_audio(digits: str, on_ms: int, off_ms: int, row_dbfs: float, col_dbfs: float) -> list[int]:
    out = [0] * (RATE // 5)
    ar, ac = 32767 * 10 ** (row_dbfs / 20), 32767 * 10 ** (col_dbfs / 20)
    for d in digits:
        r = next(i for i, k in enumerate(KEYS) if d in k)
        c = KEYS[r].index(d)
        fr, fc = ROWS[r], COLS[c]
        out += [round(ar * math.sin(2 * math.pi * fr * n / RATE) + ac * math.sin(2 * math.pi * fc * n / RATE))
                for n in range(on_ms * RATE // 1000)]
        out += [0] * (off_ms * RATE // 1000)
    return out + [0] * RATE


def radio_digits(dut, leg: int, start: int = 0) -> str:
    """Digits the node reported for the radio's leg (``event dtmf leg<N> d``)."""
    return "".join(m.group(1) for line in dut.lines[start:]
                   if (m := re.match(rf"^event dtmf leg{leg} (\S)$", line)))


def fnv1a64(samples: list[int]) -> int:
    h = 0xCBF29CE484222325
    for b in struct.pack(f"<{len(samples)}h", *samples):
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def _xorshift32(state: int):
    while True:
        state ^= (state << 13) & 0xFFFFFFFF
        state ^= state >> 17
        state ^= (state << 5) & 0xFFFFFFFF
        yield state


def _vector_hash(file: str, name: str) -> int:
    m = re.search(rf"^{name}\s.*fnv1a64=(0x[0-9a-f]+)", (CAPTURES / file).read_text(), re.M)
    assert m, f"{name} not in {file}"
    return int(m.group(1), 16)


def asl3_vector_audio() -> dict[str, list[int]]:
    """Codec output rebuilt from the ASL3 capture vectors and checked bit
    for bit against the hashes ASL3 recorded: 1000 random GSM frames
    decoded (20 s of vocoder output: random LPC filters over random
    excitation, formant-like resonances moving every 20 ms), random ADPCM
    codes decoded, and the 1 kHz test tone through ADPCM."""
    rng = _xorshift32(0x0BADC0DE)
    frames = bytearray()
    for _ in range(1000):
        f = bytearray(next(rng) >> 24 for _ in range(33))
        f[0] = 0xD0 | (f[0] & 0x0F)
        frames += f
    gsm = GsmDecoder().decode(bytes(frames))
    assert fnv1a64(gsm) == _vector_hash("asl3-gsm-1998-1999.vectors.txt", "rand-dec"), "GSM rand-dec differs from ASL3"
    rng = _xorshift32(0x0BADC0DE)
    adpcm = AdpcmState().decode(bytes(next(rng) >> 24 for _ in range(16000)))
    assert fnv1a64(adpcm) == _vector_hash("asl3-adpcm-1998-1999.vectors.txt", "rand-dec"), \
        "ADPCM rand-dec differs from ASL3"
    tone = [(0, 5657, 8000, 5657, 0, -5657, -8000, -5657)[i % 8] for i in range(24000)]
    tone_dec = AdpcmState().decode(AdpcmState().encode(tone))
    assert fnv1a64(tone_dec) == _vector_hash("asl3-adpcm-1998-1999.vectors.txt", "tone1k-dec"), \
        "ADPCM tone1k-dec differs from ASL3"
    return {"gsm_rand_dec": gsm, "adpcm_rand_dec": adpcm, "adpcm_tone1k_dec": tone_dec}


def synthetic_speech(seconds: float, seed: int) -> list[int]:
    """Voiced syllables (every harmonic of a gliding pitch up to 3.9 kHz,
    shaped by three gliding formants, with spectral tilt and a syllabic
    envelope), separated by noisy consonants and pauses. Not speech, but it
    has what makes speech hard for a DTMF decoder: harmonics crossing every
    DTMF frequency, two or three strong resonances at a time."""
    rnd = random.Random(seed)
    out: list[int] = []
    total = int(seconds * RATE)
    while len(out) < total:
        n = int(rnd.uniform(0.12, 0.35) * RATE)
        f0a, f0b = rnd.uniform(85, 260), rnd.uniform(85, 260)
        formants = [(rnd.uniform(250, 900), rnd.uniform(250, 900)),
                    (rnd.uniform(850, 2400), rnd.uniform(850, 2400)),
                    (rnd.uniform(2200, 3300), rnd.uniform(2200, 3300))]
        level = 32767 * 10 ** (rnd.uniform(-20, -6) / 20)
        phases = [rnd.uniform(0, 2 * math.pi) for _ in range(int(3900 / min(f0a, f0b)) + 2)]
        seg = []
        block = 80
        for b0 in range(0, n, block):
            frac = b0 / n
            f0 = f0a + (f0b - f0a) * frac
            fm = [a + (b - a) * frac for a, b in formants]
            env = math.sin(math.pi * min(1.0, (b0 + block / 2) / n)) ** 0.7
            gains = {}
            for k in range(1, int(3900 / f0) + 1):
                f = k * f0
                g = sum(1 / (1 + ((f - F) / (60 + F * 0.05)) ** 2) for F in fm) / math.sqrt(k)
                gains[k] = g
            norm = level * env / max(1e-9, sum(gains.values()) ** 0.5 * 2)
            for i in range(min(block, n - b0)):
                v = 0.0
                for k, g in gains.items():
                    p = phases[k] + 2 * math.pi * k * f0 / RATE
                    phases[k] = p
                    v += g * math.sin(p)
                seg.append(v * norm)
        out += seg
        gap = rnd.random()
        if gap < 0.4:  # a fricative: differenced noise
            m = int(rnd.uniform(0.05, 0.12) * RATE)
            a = 32767 * 10 ** (rnd.uniform(-30, -18) / 20)
            prev = 0.0
            for _ in range(m):
                w = rnd.uniform(-a, a)
                out.append(w - prev)
                prev = w
        out += [0] * int(rnd.uniform(0.02, 0.2) * RATE)
    return [round(v) for v in out[:total]]


@pytest.mark.scenario("DTM-01")
async def test_DTM_01_dtmf_over_a_link_and_from_rf(make_dut, make_peer, details, scenario_trace):
    """All 16 digits are decoded over a link (IAX2 DTMF from a client in both
    framings and from a node link; never forwarded) and from receive audio
    (at two levels and with twist); none are found in a speech-like corpus;
    RF digits run no command unless RF commands are turned on."""
    base = Path(scenario_trace.jsonl_path)

    # Over a link: real time, scripted peers.
    dut = make_dut(nodes={PEER_NODE: "127.0.0.1:4569"}, port=_port(5))
    client_peer = await make_peer()
    client = await client_call(client_peer, dut, user=LINK_CLIENT_NOCMD)
    node_peer = await make_peer()
    link = await link_in(node_peer, dut)
    st = await dut.status()
    legs = {leg["kind"]: leg["leg"] for leg in st["legs"]}
    client_leg, node_leg = legs.get("client"), legs.get("node")
    assert client_leg and node_leg, st
    got = {}
    for name, leg, call, mode in (("client_rfc", client_leg, client, "rfc"),
                                  ("client_begin_end", client_leg, client, "begin_end"),
                                  ("node_link", node_leg, link, "begin_end")):
        n = len(dut.lines)
        await call.send_dtmf(ALL_DIGITS, mode=mode, duration=0.04, gap=0.04)
        await dut.wait_line(rf"^event dtmf leg{leg} D$", 5, start=n)
        got[name] = radio_digits(dut, leg, n)
    details["over_a_link"] = got
    for name, digits in got.items():
        assert digits == ALL_DIGITS, f"{name}: decoded {digits!r}"
    await flushed(dut)
    forwarded = [f for _, s, _, f in dut_packets(dut) if s == dut.addr and isinstance(f, FullFrame)
                 and f.frametype in (FrameType.DTMF, FrameType.DTMF_BEGIN)]
    assert not forwarded, "the DUT forwarded DTMF"
    dut.stop()

    # From receive audio, on the simulated clock.
    dut = radio_dut(make_dut, 6)
    leg = (await dut.radio_status())["leg"]
    rf = {}
    for name, (on, off, row, col) in {"80ms_-10dBFS": (80, 80, -10, -10),
                                      "50ms_-25dBFS_twist": (50, 50, -25, -21),
                                      "200ms_-6dBFS_normal_twist": (200, 100, -6, -10)}.items():
        path = write_raw(base.with_suffix(f".dtmf-{name}.raw"), dtmf_audio(ALL_DIGITS, on, off, row, col))
        n = len(dut.lines)
        got = await dut.request(f"radio rx-file {path}", r"^ok rx-file")
        samples = int(got.split()[2])
        await dut.advance((samples // RATE + 2) * 1000)
        rf[name] = radio_digits(dut, leg, n)
    details["from_rf"] = rf
    for name, digits in rf.items():
        assert digits == ALL_DIGITS, f"RF {name}: decoded {digits!r}"
    # RF commands are off: *70 from RF is decoded but runs nothing.
    n = len(dut.lines)
    star70 = write_raw(base.with_suffix(".dtmf-star70.raw"), dtmf_audio("*70", 100, 100, -10, -10))
    await dut.request(f"radio rx-file {star70}", r"^ok rx-file")
    await dut.advance(5_000)
    after = dut.lines[n:]
    details["rf_star70_commands_off"] = [line for line in after if "leg" in line]
    assert radio_digits(dut, leg, n) == "*70"
    assert not any(line.startswith(("event status for", "event command")) for line in after), \
        "a command ran from RF with RF commands off"

    # No false digits in the corpus.
    corpus = {"synthetic_speech": synthetic_speech(20.0, 1)}
    corpus["synthetic_speech_adpcm"] = AdpcmState().decode(AdpcmState().encode(synthetic_speech(10.0, 2)))
    corpus.update(asl3_vector_audio())
    false = {}
    for name, x in corpus.items():
        path = write_raw(base.with_suffix(f".corpus-{name}.raw"), x)
        n = len(dut.lines)
        await dut.request(f"radio rx-file {path}", r"^ok rx-file")
        await dut.advance((len(x) // RATE + 2) * 1000)
        false[name] = {"seconds": round(len(x) / RATE, 1), "digits": radio_digits(dut, leg, n)}
        path.unlink()
    details["corpus"] = false
    details["corpus_note"] = ("synthetic speech and audio rebuilt from the ASL3 capture vectors; "
                              "no redistributable recorded speech corpus yet")
    bad = {k: v["digits"] for k, v in false.items() if v["digits"]}
    assert not bad, f"false digits: {bad}"
    dut.stop()

    # With RF commands on, the same *70 runs.
    dut = radio_dut(make_dut, 7, rf_commands=True)
    leg = (await dut.radio_status())["leg"]
    st = await dut.radio_status()
    assert st["rf_commands"]
    n = len(dut.lines)
    await dut.request(f"radio rx-file {star70}", r"^ok rx-file")
    await dut.advance(5_000)
    status = [line for line in dut.lines[n:] if line.startswith(f"event status for leg{leg}")]
    details["rf_star70_commands_on"] = status
    assert status, "*70 from RF did not run with rf_commands on"
