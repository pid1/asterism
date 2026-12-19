# Nanit Light & Sound

A nursery night light, sound machine and clock (ESP32-S3-WROOM-1U) running
Asterism as a node with a speaker: whatever the node hears, linked audio
and its own announcements, plays out loud. The lamp and the four-digit clock
show what the node is doing.

Firmware crate: `firmware/asterism-nanit`. Board id for updates: `nanit`.

Asterism replaces the stock firmware completely. The unit stops working
with Nanit's app and service until you put the stock image back, so **back
up the stock flash first** and keep the dump private: it holds the unit's
own keys. Nothing here is affiliated with Nanit.

## Hardware

| Part | Detail |
|---|---|
| Module | ESP32-S3-WROOM-1U, 16 MB flash, 8 MB octal PSRAM (the same memory layout as the generic build) |
| Speaker | ES8311 codec at I2C 0x18 (SDA 41, SCL 38), I2S BCLK 40, WS 42, DOUT 39, no MCLK (the codec clocks from BCLK); amplifier enable on GPIO7 |
| Clock | TM1652 LED driver on UART2 TX (GPIO2), 19200 baud, 8 data bits, odd parity |
| Lamp | Red 10, green 11, blue 12, white 13; enable 9; latch 46 (colours take effect on its rising edge). The channels are on or off; brightness is PWM on the latch (LEDC, 5 kHz), even from 5 to 100% with a slight flicker below that |
| Buttons | Top GPIO0; brightness up 14, down 21; volume up 48, down 47. All low while pressed |

The pin map was worked out for the
[knee-deep-in-the-crib](https://github.com/pid1/knee-deep-in-the-crib)
project and confirmed there on hardware.

## What it does

| | |
|---|---|
| Speaker | A receive-only local leg on the bridge. Each 20 ms, 8 kHz frame is upsampled to 32 kHz (four-phase windowed-sinc low-pass) and played on both channels. The amplifier is on only while sound is arriving, plus 1.5 s. The speaker never keys the node: it has no microphone path |
| Announcements | Link changes go to local legs with the default `announce_mode = local`, so connect, disconnect and failed-link tones (or phrases, with a phrase bank) play on the speaker |
| Clock | Node number at power-on (scrolled, as are all texts longer than four characters); `SEtUP` when not set up; `JOIn` while joining Wi-Fi; `no nEt` without Wi-Fi; `On` online (`LAn` without a node password, `rEG` registering, `rEG-` registration failed); `L` and the count while legs are up. A new leg's node number or name scrolls once, a lost one scrolls with a `-` in front. The colon is lit while audio plays. The node number scrolls once a minute while idle |
| Bluetooth pairing | The six-digit passkey scrolls as `PAIr 123456` until pairing ends |
| Lamp | Blue while a Bluetooth setup window is open (the clock shows `bLE`) and while pairing; white for 1 s when a leg comes up, red for 1 s when one goes down; green while audio plays (also while muted); solid purple while muted or at volume 0; amber when not set up or without Wi-Fi; otherwise off. Every lamp colour has a clock text with it; while muted the clock shows a point after its text |
| Top button | Short press: mute or unmute (in an open Bluetooth onboarding window, it admits the waiting client instead). Long press (3 s): a Bluetooth onboarding window. Held while power comes on, it enters ROM download mode instead |
| Volume buttons | Volume in steps of 10, 0 to 100. The clock shows `u 70` and the lamp is blue (purple at 0) for 1.5 s, as the MagTag's volume bar. Saved 3 s after the last press |
| Brightness buttons | Lamp brightness, 0 (off) to 7 (full). The clock shows `br 3` and the lamp lights white at that level for 1.5 s. Saved 3 s after the last press. At 0 the lamp still shows the pairing blue and the button colours, dimly. The clock keeps its own fixed brightness |

Power saving is off as on every board: the shared `sdkconfig.defaults` pins
it off and the log shows `Wi-Fi: power save off (WIFI_PS_NONE)`.

Settings read only by this board and the MagTag: `volume` (0 to 100, default 70; 0 mutes).
Read only by this board: `brightness` (0 to 7, default 7). Mute is not saved:
the speaker is unmuted after a restart. The microphone, the temperature sensor and the fuel
gauge are not used.

## Installing

Stock firmware switches USB off once it boots, so the first time the unit
must be in ROM download mode: hold the top button while plugging in USB-C
(switch it off first if the battery is in). It shows up as "USB JTAG/serial
debug unit". Back up the whole flash before writing anything:

```sh
esptool --port /dev/cu.usbmodemXXXX --before no-reset --after no-reset read-flash 0 0x1000000 nanit-backup.bin
esptool --port /dev/cu.usbmodemXXXX --before no-reset --after no-reset verify-flash 0 nanit-backup.bin
```

Don't pass `--baud`: the USB Serial/JTAG link breaks when esptool changes it.
Then, as for any board:

```sh
flash nanit                       # build, flash, write settings from firmware/secrets.toml
provision --secrets other.toml    # or settings from another file
```

Asterism keeps USB up, so later flashes need no button. To go back to
stock, enter download mode and write the backup at 0x0.

## Verified

On one unit, 2026-12-11, firmware 0.1.0 built at commit 255badb, flashed with
`flash nanit --no-provision` and `provision --secrets …`:

- **Boot:** octal PSRAM found (8 MB, test OK), 16 MB flash, internal heap 336
  KiB free at boot, 211 KiB after Wi-Fi, node and web UI; static internal RAM
  106.2 KiB.
- **Wi-Fi, node, web UI:** connected, power save off, UDP bound on the
  configured port, web UI answering on port 80.
- **Registration:** HTTPS registration accepted (`registered node …; server
  sees …:<port>`), on a server record of its own with its own IAX port.
- **Speaker:** a harness client (MD5 account) called the node over the LAN
  and sent four tones in turn (440, 554, 659, 880 Hz, 1 s each); a laptop
  microphone beside the unit recorded 430, 552, 660 and 890 Hz in that order
  (peak bins of 0.5 s windows), then silence after the hang-up.
- **Lamp:** green throughout that call's audio and off about 1.5 s after it
  (seen through the laptop camera).
- **Clock** (by eye, through the laptop camera): after a restart the node
  number scrolls out, then `JOIn`, `rEG` while registering, then `On`. During
  a client call the leg's scroll, `L   1` and the lit colon show, though the
  lamp's glow makes them hard to read on camera.
- **Node link and announcements:** the test client sent `*2` and later `*1`
  for a public node (monitor only, by agreement: nothing was sent to it).
  The link came up and went down cleanly, no audio arrived over it, and the
  laptop microphone recorded two bursts of CW at about 790 Hz from the
  speaker, the connect and the disconnect announcements.
- **AUTH-00** (2026-12-12, a spare Nanit, hardened, built with
  `--features no-auth` and installed as a signed update): from a Mac on the
  LAN, `ASTERISM_DUT_AUTH=none conformance scenarios` passed TOK-02 and
  AUTH-00. A node's and a client's NEW were both rejected after the token
  check. As a control, the test client with its valid account was also
  rejected, with no MD5 challenge, while the same node had accepted it on
  a normal build.
- **BR-03** (2026-12-12, scripted clients on a Mac on the LAN, every
  client sending a tone at once; `scenarios/test_load.py`):
  - **Short runs:** 60 s with 7 talkers stayed up. Per leg, 87–99.8 % of
    frames arrived; the later legs lost the most, because the 8 KiB send
    ring overflowed (`tx queue dropped` about 600 a minute).
  - **10-minute runs** first reset the board after about 2.5 min (task
    watchdog). The cause was the registration refresh's TLS handshake,
    seconds of maths with no break, which kept a core's idle task from
    running (#101). With that fixed, 5 talkers ran the full 10 minutes:
    no reset, 99.89 % or more of every leg's frames, every PING answered,
    and registration refreshing throughout. BR-03 still marks it failed
    for one 160 ms gap (its limit is 100 ms).
  - **7 talkers** saturate the Wi-Fi link: about 600 send errors a
    minute, and after about 4 min the Wi-Fi task held core 0 past the
    watchdog (#103). Since 2026-12-18 the S3 boards keep Wi-Fi's hot
    paths in IRAM with 16 RX and 16 TX buffers, with which an E290 passed
    8 talkers for 10 minutes.
  - **7 talkers, rerun 2026-12-19** (the board's full bridge: its speaker
    is the eighth leg), on the IRAM build and on a Nanit hardened in
    release mode with Secure Boot: **passed**. 10 minutes, every leg up
    to the end with 100 % of its frames and no gap over 20 ms, 147 of 147
    PINGs answered (worst 18.7 ms), every HANGUP acknowledged; on the
    board 0 send errors, 0 dropped from the send ring (at most 2.4 of
    8 KiB used), no tick later than 5 ms (worst 2.4 ms), no reset.
  - **Node ticks** stayed on time throughout.
- **Not yet checked:** the passkey on the clock, the top button's 3 s Bluetooth press, a
  transceive link to a node of our own.
