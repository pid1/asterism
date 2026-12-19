# Radio audio processing

> **Planned.** No board drives a radio yet ([#33](https://github.com/pid1/asterism/issues/33)).
> The crates below are the radio port a board will use: the receive and
> transmit signal processing, and the port logic that puts a radio on the
> bridge with a timeout timer and station ID. They are tested on the host
> only, with a simulated radio (conformance scenarios TOT-01, ID-01 and
> DTM-01): none of it is in firmware, and none of it has run against a
> radio.

All are `no_std`, use no `unsafe` and no floating point (the ESP32-S2 has no
FPU), and are sans-IO: the caller feeds one 20 ms frame of 8 kHz audio (160
samples) at a time, and time is the number of samples fed (or, for
`asterism-radio`, the node's clock). The three DSP crates and the CW ID
allocate nothing.

| Crate | What it does | Issue |
|---|---|---|
| `asterism-dsp-cos` | Software carrier-operated squelch: decides from the receive audio when someone is transmitting, keeps the first syllable, drops kerchunks | [#34](https://github.com/pid1/asterism/issues/34) |
| `asterism-dsp-ctcss` | CTCSS tone encoder (transmit) and decoder (receive) | [#38](https://github.com/pid1/asterism/issues/38) |
| `asterism-dsp-dtmf` | DTMF decoder for receive audio, and muting of DTMF on the links | [#37](https://github.com/pid1/asterism/issues/37) |
| `asterism-plugin-id-cw` | Station ID: the callsign in CW | [#36](https://github.com/pid1/asterism/issues/36) |
| `asterism-radio` | The radio port: receive audio through COS and DTMF into the bridge, bridge audio out with PTT, the timeout timer, station ID and the callsign gate | [#35](https://github.com/pid1/asterism/issues/35), [#36](https://github.com/pid1/asterism/issues/36), [#39](https://github.com/pid1/asterism/issues/39) |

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
- **Commands from RF are off by default** (`rf_commands`): who may send
  link commands over the air (everyone, or only with a PIN) is not decided
  yet ([#37](https://github.com/pid1/asterism/issues/37)), so decoded
  digits are only reported until the owner turns commands on.

## The radio port (`asterism-radio`)

A platform implements `asterism_core::radio::AudioPort` (receive frames in;
transmit frames and the PTT line out; optionally the radio's squelch line)
and calls `Radio::tick` after the node's tick every 20 ms. The radio joins
the bridge as a local leg.

- **Receive:** every frame goes through the DTMF decoder (digits go to the
  node's command handler for the radio's leg, the one IAX2 DTMF uses), then
  DTMF muting (one frame of delay; frames with a tone become silence), then
  the software COS (gated by the squelch line when the port has one);
  what COS releases keys the bridge. A closed squelch line resets the DTMF
  decoder. Because muting comes before COS, a transmission of DTMF alone
  never keys the links.
- **Transmit:** bridge audio for the radio (other legs talking,
  announcements) keys PTT, which stays on for a hang time (500 ms) after
  the last frame, under the timeout timer and with the station ID below.
  The radio's own receive audio is never sent back to it.

| Setting (host `[radio]`) | Default | |
|---|---|---|
| `callsign` | unset | Sent as the CW ID. **Unset: nothing is ever transmitted** |
| `timeout_ms` | 180 000 | Timeout timer (ASL3 `totime`); 10 s to 30 min |
| `hang_ms` | 500 | PTT held after the last audio; up to 10 s |
| `id_interval_ms` | 540 000 | Longest time from transmit activity to the next ID (ASL3 `idtime`); 60 to 600 s |
| `polite_id_ms` | 30 000 | Polite ID window (ASL3 `politeid`); below the interval |
| `rf_commands` | false | Decoded DTMF may run link commands |
| `mute_dtmf` | true | Keep DTMF off the links |
| `half_duplex` | true | Never key up while the receiver hears someone (the squelch line, or the software squelch with a burst pending or open): link audio that arrives meanwhile is dropped, and an ID waits for a clear channel. An over already keyed finishes. Turn off only for a full-duplex (repeater) port |

On the host the port is simulated (`[radio]` in the configuration and
`--sim-clock` for a clock tests move; see
[configuration](configuration.md#simulated-radio-host-only-tests)). Board
settings for these do not exist yet.

## Station identification and timeout

> **Planned for hardware.** This is what the radio port does with the
> host's simulated radio today; no board has a radio yet.

What the firmware will do when it transmits:

- **Half duplex by default.** It never keys up while the receiver hears
  someone, so link audio does not talk over a station on a simplex
  channel; that audio is dropped, and an ID due meanwhile goes out once the
  channel is clear. A link and a station starting in the same instant still
  collide (an over already keyed finishes). `half_duplex = false` is for a
  full-duplex port.

- **Station identification.** The callsign in CW at 20 WPM on 800 Hz, at
  −20 dBFS peak, below voice. The first transmission after an ID starts a
  540 s cycle; when the cycle ends the ID is sent, under the audio if the
  node is transmitting, or on its own if the channel is idle, so the last
  transmission of a conversation is always followed by an ID. A
  transmission that ends within 30 s of the cycle's end is identified at
  once, at its tail (the polite ID). This follows ASL3's `idtime` and
  `politeid`: an ID within 540 s of any moment of transmitting, and one
  after the last. An idle node does not identify.
- **Timeout timer.** PTT held for 180 s without a break drops at once and
  stays down, whatever the links send, until they have been quiet for the
  hang time. Then the timer rearms and the node sends a short falling
  three-note timeout tone, followed by the ID if one is owed. While timed
  out nothing is transmitted, not even an ID. The hardware one-shot on the
  PTT line that backs this up if the firmware hangs is not built yet
  ([#35](https://github.com/pid1/asterism/issues/35)).
- **Callsign gate.** Without a callsign the node never keys its
  transmitter; receiving and the links work as before.
- **Access control.** DTMF commands from RF are off by default. Audio
  from the internet links is transmitted only under the timeout timer and
  with the ID. PTT is off from the first moment the port is driven.

In the US the rules are in 47 CFR Part 97: §97.119 asks a station to
identify at the end of each communication and at least every ten minutes
during it, and §97.109 covers control of a station (an internet-linked
simplex node is a grey area there). Other countries' rules differ.
Operating the node within the rules that apply to you is your
responsibility as the licensee. This page describes what the software
does; it is not legal advice.

## Not yet tested

- On hardware: no false COS opens over an hour of idle channel; a toned radio
  opening on the node's transmissions; untoned carriers rejected.
- Against recorded speech: the repository has none that may be redistributed,
  so talk-off (DTMF, CTCSS) and COS were tested with synthetic speech and
  with audio rebuilt from the ASL3 captures. The DTM-01 conformance scenario
  ([#39](https://github.com/pid1/asterism/issues/39)) uses the same
  substitute until a redistributable speech corpus is added.
- The timeout timer, station ID and PTT on a radio: so far only against the
  simulated port (TOT-01, ID-01). The ID's level against real voice levels
  and deviation is to be checked on hardware.
