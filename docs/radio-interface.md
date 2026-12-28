# Radio interface hardware

> **Planned.** Nothing here has been built, and no pinout below has been
> measured on a radio yet ([#33](https://github.com/pid1/asterism/issues/33)).
> Do not wire anything from this page until the
> [measurements](#measurements) are filled in. For the software side, see
> [Radio audio processing](radio.md).

Target radios: a Baofeng UV-5RM Plus handheld with the Kenwood-style two-pin
(K1) connector, and an AnyTone AT-778UV mobile through its 8-pin microphone socket.

## Safety rules

- PTT is off at power-on, reset, crash and with the interface unplugged.
- The hardware PTT watchdog ([#35](https://github.com/pid1/asterism/issues/35))
  works before anything connects to a radio's PTT.
- Every transmit test goes into a dummy load at the lowest power, keyed by the
  licensee.

## Published pinouts (2026-12-21)

### AT-778UV microphone socket

The manual prints a numbered diagram "in the front view of connector". Its
numbering runs opposite to the usual RJ-45 (T568) numbering: manual pin
*n* is T568 pin 9 − *n*. That one fact explains most of the disagreement
between sources.

| Manual pin | T568 pin | T568B wire | Function |
|---|---|---|---|
| 8 | 1 | orange/white | keypad serial data |
| 7 | 2 | orange | **+5 V** |
| 6 | 3 | green/white | DOWN |
| 5 | 4 | blue | UP; also hand-microphone speaker audio (reported) |
| 4 | 5 | blue/white | MIC GND |
| 3 | 6 | green | MIC |
| 2 | 7 | brown/white | PTT |
| 1 | 8 | brown | GND |

| Source | Kind | Agrees? |
|---|---|---|
| [Manual, revision A2.171005](https://www.rigpix.com/anytone/at778uv_manual.pdf), p. 10; [another copy](https://www.qsl.net/k/kd7tww/Radios/Anytone%20Radios/at_778uv.pdf), p. 10 | manufacturer | The reference. Does not mention receive audio on the socket |
| [Tigertronics](https://tigertronics.com/sl_wirebm.htm), jumper picture | interface maker | Yes, in T568 numbers: ground 8 and 5, PTT 7, MIC 6, receive audio 4 |
| Tigertronics, text table on the same page | interface maker | **No**: says pin 1 MIC, pin 2 GND. It contradicts their own picture. In T568 numbers, pin 2 is +5 V, so grounding it would short the radio's supply |
| [Digirig cable thread](https://forum.digirig.net/t/cable-for-anytone-at-778uv/190) | forum; users report it working | Yes, in manual numbers. Adds receive audio on pin 5 (UP) through a capacitor; without one the DC triggers UP |
| [Digirig home-brew thread](https://forum.digirig.net/t/at-778uv-home-brew-cable-or-box-solved/821) | forum | Yes, and its wire colors (green MIC, brown/white PTT, brown GND) confirm the reversed numbering |
| [Hamlib PR 2233](https://github.com/Hamlib/Hamlib/pull/2233) | developer testing on the radio | Yes for pin 8 (serial, 9600 baud); PTT is a separate pin |

No service manual or schematic was found. Still open: the PTT voltage and
current, the MIC bias, and the level on pin 5.

**External speaker jack:** the manual (p. 6 and 7) says it must not be
grounded, and Tigertronics says grounding it shorts one side of the audio
amplifier. Treat both contacts as live.

**Other radios.** Hamlib lists the Retevis RT95, CRT Micron UV, Midland DBR2500
and Yedro YC-M04VUS as the same design; nobody there has tested one. The
socket type proves nothing by itself.

### K1 two-pin connector

| Contact | Function |
|---|---|
| 2.5 mm tip | speaker + |
| 2.5 mm ring | serial data from the radio (programming); unused here |
| 2.5 mm sleeve | ground |
| 3.5 mm tip | supply from the radio, or second PTT; varies by model |
| 3.5 mm ring | MIC + |
| 3.5 mm sleeve | PTT, and serial data to the radio; **not ground** |

Joining the two sleeves transmits.

| Source | Kind | Agrees? |
|---|---|---|
| [Kenwood TK-3170/3173 service manual](https://manuals.repeater-builder.com/Kenwood/tk/TK-3173/TK-3173_B51-8781-00.pdf), schematic, J1 | manufacturer, but of the original Kenwood design | Yes. The 3.5 mm tip carries 5 V through 100 Ω |
| [OH2GVB speaker-mic](https://uuki.kapsi.fi/dl/uv5r_spkmic.pdf) and [mic input](https://uuki.kapsi.fi/dl/uv5r_mic_input.pdf) drawings | reverse-engineered from a UV-5R | Yes. 3.5 mm tip unused; MIC biased from 3.3 V through 2.9 kΩ |
| [AIOC pinout](https://github.com/skuep/AIOC/blob/master/doc/images/k1-aioc-pinout.svg) | open hardware tested on a UV-5R | Yes. Calls the 3.5 mm tip PTT2 |
| [slomkowski.eu](https://slomkowski.eu/tutorials/baofeng-uv-5r-constant-power-connector-hack/) | measured, UV-5R board VER17 | 3.5 mm tip is 3.3 V through 10 kΩ, and is the second PTT input |
| [pinouts.ru](https://pinouts.ru/HeadsetsHeadphones/kenwood_protalk.shtml) | secondary, cites Kenwood | Mostly. Shows the 2.5 mm ring as ground, not serial data |
| [24 Hours of Lemons forum](https://forums.24hoursoflemons.com/viewtopic.php?id=37228) (read as a search extract) | forum | **No** on the 3.5 mm sleeve: calls it ground. Grounding it transmits |

No Baofeng service manual was found. Models differ, above all on the 3.5 mm
tip.

**UV-5RM Plus.** The [manual](https://baofeng.s3.amazonaws.com/Baofeng_UV-5RM_PLUS_K5PLUS_User_Manual_20250427.pdf)
lists the accessory connector only as a "2 pin Kenwood jack", with no contact
assignment. The UV-5R drawings above are a different radio, so for this model
the table is a prediction until measured. From the same manual:

- Speaker output is rated 1 W into 16 Ω, which is about 4 V RMS: far more than
  a codec's line input takes, so the receive divider has to be sized for it.
- Its troubleshooting table gives a headset that is not fully plugged in as a
  cause of the radio transmitting continuously. The cable's plug has to seat
  fully, and a half-inserted plug can key the radio.
- Transmit power is only HIGH or LOW, with no wattages given. Sellers
  advertise 5 W or 10 W.

## Measurements

Rules for every step:

- Resistance and continuity only with the radio **off** and disconnected from
  power. Voltage only with the red lead in the V jack.
- Never let two contacts touch. On the AT-778UV, +5 V sits between DOWN and
  the serial line, so work on a cable's separated wires, not in the socket.
- Do not ground either contact of the AT-778UV speaker jack.
- No Asterism hardware is connected for any of this.

### A. AT-778UV, nothing transmits

Use a sacrificial straight-through 8-wire Ethernet cable with one end cut and
the wires fanned out and separated. T568B colors are in the table above.

| Step | Do | Expect | Measured |
|---|---|---|---|
| A1 | Cable unplugged from the radio: continuity from each plug contact to its wire. Contacts up, clip down, cable toward you: T568 pin 1 is on the left | colors as in the table | |
| A2 | Radio off, power lead disconnected, cable plugged in: resistance from brown to the antenna connector's shell | under 1 Ω | |
| A3 | Same: blue/white to brown | near 0 Ω | |
| A4 | Dummy load on. CHAN MENU 13 (TX OFF) set to OFF on the channel in use, power (CHAN MENU 3) at LO. Press the hand microphone's PTT: the radio must beep and not transmit. **Stop if it transmits** | beep | |
| A5 | Radio off, swap the hand microphone for the cable, radio on. DC volts, black on brown, red on each other wire | orange about 5 V; the rest unknown | |
| A6 | Join brown/white to brown through a 1 kΩ resistor | the same beep as A4 | |
| A7 | DC volts on brown/white while joined through 1 kΩ | the volts equal the mA through the resistor | |
| A8 | FUNCTION MENU 16 at HAND, squelch open (steady noise). AC volts, blue to brown, at low, normal and full volume | audio, if the forum reports are right | |
| A9 | DC volts, blue to brown, same setting | about 3.3 V reported | |
| A10, only if A8 finds no audio | Menu 16 at MAIN, a plug with bare leads in the speaker jack: DC volts from **each** contact to brown, one at a time | about half the supply on both means neither is ground | |
| A11, only if A8 finds no audio | AC volts between the two speaker contacts, normal volume | audio | |

### B. Baofeng, nothing transmits

Use a K1 speaker microphone with its case open, or a K1 plug with bare wires.

Set the UV-5RM Plus first: menu 2 (TXP) LOW, menu 3 (SAVE) OFF, menu 4 (VOX)
OFF, menu 9 (TOT) 15 seconds. TXP does not take effect in channel mode, so use
frequency (VFO) mode. Plug and unplug only with the radio off, and push the
plug fully home: a half-inserted plug can transmit.

| Step | Do | Expect | Measured |
|---|---|---|---|
| B1 | Unplugged from the radio: continuity from each of the six plug contacts to its wire; note the colors | | |
| B2 | Speaker mic only: resistance between the two sleeves, PTT released, then pressed | open, then near 0 Ω | |
| B3 | Radio off, battery **removed**, plug in: 2.5 mm sleeve to the antenna connector's shell | under 1 Ω | |
| B4 | Same: 3.5 mm sleeve to the antenna connector's shell | **not** 0 Ω | |
| B5 | Dummy load on, battery on, lowest power, radio on, PTT not pressed. DC volts, black on the 2.5 mm sleeve, red on the 3.5 mm sleeve | about 3 to 5 V | |
| B6 | Same, red on the 3.5 mm ring | unknown | |
| B7 | Hold SK2 to open the squelch. Start at low volume. AC volts, 2.5 mm tip to sleeve, at low, normal and full volume; then DC volts | audio, up to about 4 V; DC near 0 | |

### C. Transmits: dummy load, lowest power, licensee keying

Set the radio's own transmit timeout to its shortest value first. Key for no
more than about 5 seconds, on a frequency you may use, after listening.

| Step | Do | Expect | Measured |
|---|---|---|---|
| C1 | Baofeng: join the two sleeves through a 1 kΩ resistor | transmits while joined, stops at once when opened | |
| C2 | Only if C1 does not transmit: the same through 100 Ω | transmits | |
| C3 | DC volts across the resistor while keyed | volts ÷ resistance is the PTT current | |
| C4 | DC volts, 3.5 mm ring to 2.5 mm sleeve while keyed | MIC bias | |
| C5 | AT-778UV: TX OFF back to ON, power at LO. Join brown/white to brown through 1 kΩ | transmits, stops at once when opened | |
| C6 | DC volts, green to blue/white while keyed | MIC bias | |

Afterwards, restore the menu settings you changed.

## Provisional design

One interface for both radios, with one cable each. The hole-by-hole build and
its schematic are in
[`hardware/radio-interface/page/build.js`](../hardware/radio-interface/page/build.js);
`node hardware/radio-interface/check_build.js` checks the breadboard layout
against the schematic and that only the optocoupler and transformers cross the
isolation. Resistor values may change after the measurements. A radio is
changed by swapping the cable and a saved level profile: there are no trimmers.

| Function | Choice | Why |
|---|---|---|
| Board | ESP32-S3-DevKitC-1 N16R8 | the memory the generic build needs; every signal is on one header |
| Codec | SGTL5000 (Teensy 4 Audio Shield) | line in and out, 8 kHz, 3.3 V, stocked at $9.80; needs a new driver |
| Audio isolation | a 600:600 Ω transformer each way | fixed attenuation that keeps the codec and the mic input within their limits; the codec sets the exact levels |
| PTT isolation | HCPL-817 optocoupler | joins the radio's PTT contact to its ground |
| PTT watchdog | heartbeat charge pump and a separate enable pin | see below |

| GPIO | Signal |
|---|---|
| 4, 5, 6 | I2S master clock (8.192 MHz), bit clock, frame clock |
| 7, 15 | I2S data to and from the codec |
| 16, 17 | I2C SDA, SCL |
| 10 | PTT enable, high to transmit |
| 11 | PTT heartbeat |

**Audio levels, calculated.** Receive: 1 kΩ and 330 Ω around the transformer
turn the UV-5RM Plus's rated 4 V RMS into 0.86 V RMS (2.4 V peak to peak; the
SGTL5000's line input takes 2.83 V). Transmit: 10 kΩ and 220 Ω give the radio
at most about 20 mV and load the codec with 10.4 kΩ (its minimum is 10 kΩ).

**Watchdog.** GPIO11 must keep toggling (every 20 ms audio tick) while GPIO10
is high. A capacitor blocks a pin that is stuck high, stuck low or floating.
`python3 hardware/radio-interface/sim_watchdog.py` simulates it: PTT releases
about 0.05 s after the heartbeat stops, and 0.24 s with capacitor tolerance,
transistor gain, supply voltage and optocoupler gain all at their worst. The
firmware must toggle GPIO11 from the audio loop itself, never from a hardware
timer or PWM, which would keep running after a crash. Three limits:

- A pin that goes high and stays there still passes one pulse, about 0.15 s in
  the simulation, if the enable pin is also high.
- A shorted optocoupler, or a shorted Q1 or C1 while the enable pin is high,
  defeats it. The radio's own timeout timer is the backstop and must be set.
- It does not limit a transmission while the firmware is healthy. The
  firmware's timeout timer and the radio's own do that.

The maintainer chose this on 2026-12-21 in place of the 200 s one-shot
described in [#35](https://github.com/pid1/asterism/issues/35).

### Simulation results

`nix shell nixpkgs#ngspice -c node hardware/radio-interface/sim_board.js`
simulates the analog board in ngspice (45), generated from the same
`build.js` as the wiring list. Results of 2026-12-22, with 3,000 random boards
(`RUNS=3000`; the default is 500):

| Check | Result |
|---|---|
| Receive, UV-5RM Plus at its rated 4 V RMS | 0.85 V RMS at the codec, 2.42 V peak to peak (limit 2.83) |
| Transmit, codec at full level | 17 mV RMS at the mic input |
| Frequency response, 300 to 3400 Hz | flat within 0.1 dB, both ways |
| 1 V of 60 Hz between node and radio grounds | about 1 µV at the codec and the mic input |
| PTT release after the firmware freezes | 0.05 s typical, 0.17 s with the heartbeat pin stuck high, 0.21 s at the slowest of 3,000 boards |
| Largest PTT current it can sink | 1.8 mA with the weakest parts. Compare steps A7 and C3 |

Every part was also shorted and opened in turn (45 failures). One makes the
radio transmit with no command: a shorted optocoupler output. Three let a
frozen firmware hold PTT: C1 shorted, and Q1 shorted collector to emitter or
base to collector. Eighteen stop it transmitting, which is safe; 23 do not
affect PTT. The radio's own timeout timer covers the first four.

**Not simulated:** the firmware, the codec's digital side, radio-frequency
pickup, transformer core saturation and breadboard contacts. The radios' PTT
and mic circuits are assumed values until they are measured.

## Off-the-shelf interfaces

Prices as listed on 2026-12-21, without shipping.

| Option | Price | Fit |
|---|---|---|
| [Digirig Mobile](https://digirig.net/product/digirig-mobile/) or [Lite](https://digirig.net/product/digirig-lite/), plus [Baofeng](https://digirig.net/product/baofeng-cables/) and [AnyTone](https://digirig.net/product/anytone-at-778uv-cable/) cables | $54.95 or $44.95, plus $34.45 each | Both radios, one set of audio levels per cable. USB; not isolated; no transmit timeout mentioned |
| [AIOC](https://github.com/skuep/AIOC) | [$32.11, out of stock](https://www.lectronz.com/products/1092) at one seller | K1 only. USB; no isolation or transmit timeout mentioned |
| [BTECH APRS-K1 PRO](https://baofengtech.com/product/aprs-k1-pro/) | $39.49 | K1 only. Keys itself when it hears audio, so the firmware does not control PTT: unsuitable |
| [LilyGO T-TWR Plus](https://lilygo.cc/products/t-twr-plus) | $52.37, sold out | An ESP32-S3 with its own radio module; replaces the radios instead of connecting them |
| Codec module, for example [ES8388](https://pcbartists.com/product/es8388-module/) | $16.99, 70 in stock | Has line in and out. The isolation, PTT and watchdog parts still have to be added |

The USB interfaces need the ESP32-S3 to be a USB host. Its built-in USB
connection is the one the console and flashing use now, and nobody has tested
these devices with Asterism. They would also still need a separate hardware
PTT watchdog.
