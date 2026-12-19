# Radio audio processing

> **Planned.** No board drives a radio yet ([#33](https://github.com/pid1/asterism/issues/33)).
> The three crates below are the receive and transmit signal processing a
> radio port will use. They are tested on the host only: none of it is in
> firmware, and none of it has run against a radio.

All three are `no_std`, allocate nothing, use no `unsafe` and no floating
point (the ESP32-S2 has no FPU), and are sans-IO: the caller feeds one 20 ms
frame of 8 kHz audio (160 samples) at a time, and time is the number of
samples fed.

| Crate | What it does | Issue |
|---|---|---|
| `asterism-dsp-cos` | Software carrier-operated squelch: decides from the receive audio when someone is transmitting, keeps the first syllable, drops kerchunks | [#34](https://github.com/pid1/asterism/issues/34) |
| `asterism-dsp-ctcss` | CTCSS tone encoder (transmit) and decoder (receive) | [#38](https://github.com/pid1/asterism/issues/38) |
| `asterism-dsp-dtmf` | DTMF decoder for receive audio, and muting of DTMF on the links | [#37](https://github.com/pid1/asterism/issues/37) |

Cycle counts below are estimates from the code, not measured on a board.

## Software COS (`asterism-dsp-cos`)

For radios with no carrier-detect line. An energy detector with level and
timing hysteresis, plus a **hiss check**: receiver noise is unpredictable
from sample to sample, speech and tones are not, so squelch tails and an open
squelch do not open it, while speech, tones and every DTMF digit do.

| Setting | Default |
|---|---|
| Open above | −40 dBFS for 60 ms |
| Close below | −43 dBFS for 500 ms |
| Pre-roll | 200 ms |
| Kerchunk filter | bursts with less than 300 ms of loud audio never reach the links (0 turns it off) |
| Release | paced: one frame out per frame in |

- **Latency.** Nothing reaches the links until a burst has 300 ms of loud
  audio; then it is released from 200 ms before its first loud frame, so the
  first frame out is about 480 ms old. Pauses are played back faster until
  the output is live again; a talker who never pauses stays 480 ms behind.
- Optional gates: the radio's own squelch line, and a tone gate (CTCSS).
- **Limits:** receiver noise filtered below about 2 kHz can look
  predictable enough to pass the hiss check; hum above −40 dBFS opens the
  detector. Tune the open level from the detector's level reading on an idle
  channel. While the output is open, the squelch tail during the 500 ms hang
  time is forwarded (no tail eliminator yet).
- About 15 KiB of state (the 960 ms ring); roughly 4,000–8,000 cycles per frame.

## CTCSS (`asterism-dsp-ctcss`)

The 50 standard tones, 67.0–254.1 Hz (150.0 Hz is left out: it can not be
told from 151.4 Hz in 250 ms). For each direction a port chooses: off, the
radio's own tone squelch or encoder, or this crate.

- **Encode:** the tone at −18 dB (configurable) below peak, phase-continuous,
  faded in and out over 10 ms so key and unkey do not click; the voice goes
  through a high-pass (≥40 dB down to 256 Hz, flat from 350 Hz). Hold PTT one
  more frame after unkey for the fade. About 35k cycles per frame.
- **Decode:** low-pass and decimation to 1 kHz, then Goertzel on the tone and
  its two neighbours over a 250 ms window. It opens when the tone is 3 dB
  above both neighbours, above −40 dBFS, at least a quarter of the band's
  energy and steady across the window; it opens in about 240 ms and releases
  in about 100 ms. About 45k cycles per frame.
- **Feed the decoder flat discriminator audio and gate it with COS.**
  Unfiltered voice can hold a steady vowel on a tone frequency, which is that
  tone.
- Not built: reverse burst, tail elimination, DCS.

## DTMF (`asterism-dsp-dtmf`)

Fixed-point Goertzel on 205-sample windowed blocks every 80 samples, with an
energy floor (−36 dBFS per tone), twist limits (8 dB normal, 6 dB reverse),
relative peak, purity (the two tones carry at least half the power) and
second-harmonic checks. The frequency is checked from each tone's phase.

- Tones of 40 ms or more are always decoded, 20 ms or less never; a 40 ms gap
  splits two presses; one press is one digit however long it is held.
- Frequency: ±1.5 % accepted, ±3.5 % rejected.
- Digits are reported as the `char` the node's DTMF command handler takes.
  Reset the decoder when the receiver squelches.
- **Muting DTMF on the links:** with one frame (20 ms) of delay nothing
  leaks; without delay up to 15 ms of each tone's start reaches the links.
- A port taking flat (not de-emphasised) discriminator audio may need a
  higher reverse twist limit.
- About 50,000 cycles per frame.
- **Commands from RF will be off by default**: who may send link commands
  over the air (everyone, or only with a PIN) is not decided yet.

## Not yet tested

- On hardware: no false COS opens over an hour of idle channel; a toned radio
  opening on the node's transmissions; untoned carriers rejected.
- Against recorded speech: the repository has none that may be redistributed,
  so talk-off (DTMF, CTCSS) and COS were tested with synthetic speech and
  with audio rebuilt from the ASL3 captures. The DTM-01 conformance scenario
  ([#39](https://github.com/pid1/asterism/issues/39)) needs a redistributable
  speech corpus.
