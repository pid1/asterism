# Platforms

A platform is **supported** when CI builds its firmware on every pull request,
the conformance catalog passes on that hardware, and it has a page here.
Anything short of all three is a candidate.

| Platform | Status | Page |
|---|---|---|
| Heltec Vision Master E290 (ESP32-S3R8) | Reference board. Runs as a registered node on real hardware: client calls, bridge, HTTPS registration, outbound node links | [heltec-e290.md](heltec-e290.md) |
| ESP32-S3, generic (16 MB flash, 8 MB octal PSRAM) | The release build. Builds in CI; verified on E290 hardware (0.1.1 release image, 2026-12-22); not yet run on a plain ESP32-S3 dev kit | [esp32-s3-generic.md](esp32-s3-generic.md) |
| Nanit Light & Sound (ESP32-S3-WROOM-1U) | A night light with a speaker, clock display and lamp. Builds in CI; speaker and lamp verified on one unit (2026-12-11) | [nanit-light-and-sound.md](nanit-light-and-sound.md) |
| Adafruit MagTag (ESP32-S2-WROVER) | E-ink, four NeoPixels, four buttons and a speaker; the one ESP32-S2 board (one core, 4 MB flash, no Bluetooth). Builds in CI; e-ink, pixels, buttons, registration, a monitor link and net audio on the speaker verified on one unit (2026-12-12) | [adafruit-magtag.md](adafruit-magtag.md) |
| Host (Linux, macOS) | For CI and the conformance harness, not a deployment target | [Development](../development.md) |
| RP2350 / Pico 2 W, STM32 + Ethernet, nRF | Candidates, not committed | |

No platform is fully supported yet. The conformance scenarios that can run
against a board (TOK-02, CLI-01, HAR-CALL-01, BR-03 and AUD-01) pass on the E290
over a LAN; the rest run against the same node code on a computer
([Conformance](../conformance.md#scenario-catalog)).

## Requirements for every board port

- **No power saving of any kind** (AGENTS.md, rule 9): Wi-Fi power save off
  at run time and shown in the status line; power management, light sleep,
  tickless idle, dynamic frequency scaling and radio power-down pinned off in
  the shared `firmware/sdkconfig.defaults` (plus a chip's own defaults file, such as `sdkconfig.defaults.esp32s2`), and checked in the effective `sdkconfig`. A panel
  controller's own sleep between updates (the E290's and the MagTag's
  e-ink) is the one allowed exception.
- **Restart only through espflash** (`monitor --reset`, `espflash reset`):
  toggling DTR/RTS on the ESP32-S3's USB Serial/JTAG port has left the
  console dead until the board was replugged (#62). On the MagTag (ESP32-S2)
  `monitor --reset` cannot restart the board: press its Reset button.

## Tested hardware

Every row is one board running one firmware image, filled in only from
results recorded on real hardware. The per-board pages have the logs.

Legend: **✓ yes** verified on that board with that image; **✗ no** tried
and failed; **— n/a** the image or board does not have the feature; **? not
tested** (no evidence either way); **? partly** some of it verified, and
the cell says what. Each cell also says what was done, so no
cell depends on the symbol alone.

| Board — firmware | Chip / flash / PSRAM | Image and how it was flashed | Tested (date, version, commit) | Boots, reports hardware | Wi-Fi | Registration | App login (Pocket Shack-style) | IAX client + bridge audio | Outbound node link | Inbound node link | DTMF commands | Conformance on hardware | Status LED | Display | Soak (timing) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Heltec Vision Master E290 — E290 firmware | ESP32-S3R8 rev v0.2 / 16 MB / 8 MB octal | `asterism-e290`, `flash e290` (espflash: bootloader, partition table, app) | 2026-11-30, 0.1.0; inbound links with the firmware of #54 | ✓ yes: chip, flash, PSRAM, heap in the boot log | ✓ yes: power save off | ✓ yes: HTTPS, server-perceived address logged | ✓ yes, once: a phone app from the internet through the port forward | ✓ yes: two clients, tone bridged; echo leg | ✓ yes: to an ASL3 3.10.9 node, transceive and monitor | ✓ yes: from the ASL3 3.10.9 reference VM, audio both ways | ✓ yes: `*1`, `*2`, `*3`, `*70` (`*76` host only) | ✓ yes: TOK-02, CLI-01, HAR-CALL-01; BR-03 with 8 talkers (2026-12-18); AUD-01 (2026-12-21) | ? not tested: toggled by firmware, not checked by eye | ✓ yes, by eye, with `--features display`: full refreshes (3.3 s) 2026-12-02, partial ones (0.5 s) 2026-12-17, the QR code scanned 2026-12-18 | ✓ yes: 10 min, link + client, 0 ticks > 5 ms late, worst 2.4 ms, 0 retransmits; 8 clients talking for 10 min, worst 1.9 ms |
| Heltec Vision Master E290 — generic firmware | ESP32-S3R8 rev v0.2 / 16 MB / 8 MB octal | `asterism-esp32s3-generic`: `flash generic` (espflash), and the merged image at 0x0 with esptool 5.6.0 from a venv | 2026-11-30, 0.1.0, e6d21e1; the 0.1.0 release image (14b48a6) 2026-12-21; the 0.1.1 release image (ecf58ca) 2026-12-22 | ✓ yes: `on generic ESP32-S3 (16 MB flash, 8 MB octal PSRAM)`, chip rev, PSRAM 8 MB | ✓ yes | ✓ yes: after `flash generic` and after the toolchain-free install | ? not tested | ✓ yes: two aslcall clients, a 3 s 1 kHz tone from one reached the other (30 of 30 windows 1 kHz) | ? not tested | ? not tested | ✓ yes: `*70` only | ✓ yes: TOK-02, CLI-01, HAR-CALL-01 | ? not tested: the generic build has an optional status LED (`status_led_gpio`), but none was provisioned (the E290's LED pin is not on the generic build's list) | — n/a: the generic build has no display | ✓ yes: 5 min, two clients, 10 tones, 0 ticks > 5 ms late, worst 1.5 ms, 0 retransmits, internal heap low-water 173 KiB free |
| Nanit Light & Sound — Nanit firmware | ESP32-S3 rev v0.2 (WROOM-1U) / 16 MB / 8 MB octal | `asterism-nanit`: `flash nanit --no-provision`, then `provision --secrets …` (espflash), over the Doom firmware of knee-deep-in-the-crib | 2026-12-11, 0.1.0, 255badb | ✓ yes: chip rev, 16 MB flash, PSRAM 8 MB (test OK), ES8311 chip id 8311 in the boot log | ✓ yes: power save off | ✓ yes: HTTPS, server-perceived address logged | ? not tested | ✓ yes: one harness client (MD5 account) sent 440, 554, 659 and 880 Hz; a laptop microphone beside the unit heard the four in order from the speaker | ✓ yes: monitor-only (`*2`) to a public node, by agreement, nothing sent; the connect and disconnect announcements played on the speaker (CW, about 790 Hz) | ? not tested | ✓ yes: `*2` and `*1` from the test client | ✓ yes: TOK-02 and, on a no-auth build, AUTH-00 (2026-12-12); BR-03 with 7 talkers | — n/a: no status LED; the lamp, by eye: green during audio, white flash on connect, red on hang-up | ✓ yes, by eye: node number scrolls at boot, then `JOIn`, `rEG`, `On`; `L   1` and the colon during a call, hard to read under the lamp | ✓ yes: 7 clients talking for 10 min ([details](nanit-light-and-sound.md)) |
| Adafruit MagTag — MagTag firmware | ESP32-S2 (WROVER) / 4 MB / 2 MB quad | `asterism-magtag` (target `xtensa-esp32s2-espidf`, `partitions-4mb.csv`): esptool (bootloader, partition table, app), one signed update over the web UI, then `provision --flasher esptool`, over CircuitPython; reflashed with `flash magtag --no-provision` (esptool, headers kept) from download mode | 2026-12-12, 0.1.0, d7a2932 | ✓ yes: one core, BLE none, PSRAM 2 MB, heap in the boot log | ✓ yes: power save off; USB console kept up by the 4 s wait before Wi-Fi | ✓ yes: HTTPS, server-perceived address logged | ? not tested | ✓ yes: harness tones ran clean (300 frames, no watchdog); a live net over a monitor link, heard in person on the speaker (quiet, as expected of the small speaker) | ✓ yes: monitor-only (`*2`) to public nodes, by agreement, nothing sent; one never brought the link up, reason not seen | ? not tested | ✓ yes: `*2` and `*1` from the test client | ? not tested | — n/a: no status LED; the NeoPixels, by eye: level meter green, green, yellow, red during the call; buttons A to D (mute, volume, dark mode) worked in person | ✓ yes, by eye: IL0373 full refresh about 2.8 s, status screen upright (registered, link, audience) | ? not tested |

## How to add a board to this chart

A new row (or a changed cell) needs a pull request with the evidence. Use
only nodes you own, with `link_allowlist` set to them, and nothing from your
secrets file in the PR: replace node numbers with 123456, addresses with
`192.168.x.x`/`203.0.113.x`, and leave out MAC addresses and callsigns.

1. **Build and flash** the image you are testing (`build-firmware <board>`,
   `flash <board>`, or a release's merged image at 0x0), and say which and
   how in the "Image" column. Record the date, the firmware version from the
   boot log and the commit.
2. **Boot and Wi-Fi**: `monitor --reset --seconds 60 --log boot.log`; paste the
   lines with the chip, flash, PSRAM, `Wi-Fi: connected`, `UDP bound` and,
   with a node password, `registration: registered node …`.
3. **Conformance on hardware**: `ASTERISM_DUT=<board's LAN address>:<iax_port>
   ASTERISM_DUT_USER=… ASTERISM_DUT_SECRET=… ASTERISM_DUT_NODE=…
   conformance scenarios` with one of the board's client accounts (set the variables
   from a script, not on the command line); paste the pass/skip summary.
4. **Client and bridge**: two IAX clients (two harness peers or a softphone
   plus a peer); one sends a 1 kHz tone, the other records it. State how many
   frames arrived and that the tone was received.
5. **DTMF**: `*70` from a `[[client]]` account with `may_command = "true"`; paste the
   `command *70` line.
6. **Node links** (if you have a second node of your own, or with the ASL3
   reference VM as in [Heltec E290](heltec-e290.md#manual-check-an-asl3-node-linking-in)):
   `*3`/`*1` outbound, an inbound link, audio each way.
7. **Soak**: two clients for 5 minutes (or a link and a client for 10), a
   2 s tone every 30 s; paste the status lines that give ticks, `late>5ms`,
   `max late`, retransmits and heap low-water.
8. **LED and display**: only by eye; say what you saw.

Mark anything you did not do as "? not tested". A board page under
`docs/platforms/` keeps the full logs.
