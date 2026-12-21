# Adafruit MagTag

Adafruit's MagTag (product 4800): an ESP32-S2 board with a 2.9" e-ink
screen, four NeoPixels, four buttons and a small speaker. Asterism runs on
it as a node with a speaker. Whatever the node hears (linked audio and its
own announcements) plays out loud. The e-ink shows the node's status
screen, the NeoPixels show what is happening, and the buttons set mute,
volume and dark mode.

Firmware crate: `firmware/asterism-magtag`. Board id for updates: `magtag`.

It is the one ESP32-S2 board, and the smallest so far: one core, 4 MB of
flash, 2 MB of PSRAM and no Bluetooth. Nothing here is affiliated with
Adafruit.

## Hardware

From Adafruit's MagTag pinout and schematic, checked on one unit:

| Part | Detail |
|---|---|
| Module | ESP32-S2-WROVER: one Xtensa LX7 core, 4 MB flash, 2 MB quad PSRAM, Wi-Fi only (no Bluetooth), native USB |
| E-ink | 2.9", 296 × 128, black and white. SPI: SCK 36, MOSI 35, CS 8, DC 7, RST 6, BUSY 5 (low while busy). This unit's controller is an **IL0373** (its user-ID read returns 0xFF); some MagTags have an SSD1680, which the firmware does not drive (its screen stays blank) |
| NeoPixels | Four on GPIO1; their power is switched by GPIO21 (low = on) |
| Buttons | A 15, B 14, C 12, D 11, left to right; pulled up, low while pressed |
| Speaker | The S2's DAC channel 1 (GPIO17) into a small amplifier enabled by GPIO16 (high = on) |
| Also on the board, unused | Light sensor (GPIO3), LIS3DH accelerometer (I2C 0x19, SDA 33, SCL 34), battery input |

## What it does

| | |
|---|---|
| Speaker | A receive-only local leg on the bridge, as on the Nanit. Each 20 ms, 8 kHz frame is upsampled to 32 kHz with an integer four-phase low-pass (the S2 has no floating-point unit), scaled by the volume, and played on the 8-bit DAC. The amplifier is on only while sound is arriving, plus 1.5 s. It never keys the node: there is no microphone path |
| Announcements | With the default `announce_mode = local`, connect, disconnect and failed-link tones and CW play on the speaker. The 4 MB layout has no `phrases` partition, so it never speaks phrases |
| E-ink | The E290's status screen (`asterism-plugin-display-status`): registration, links, clients, address. The panel is mounted the other way up from the E290's, so frames are turned 180° |
| NeoPixels | Audio playing: a level meter, green, green, yellow, red, about 10 dB a pixel. A link coming up: a rainbow sweep for 1.2 s; going down: red for 1 s. Joining Wi-Fi: a blue sweep. Not set up or no Wi-Fi: pulsing amber. Online: the rightmost pixel dim green when registered, dim amber when not. Muted: the leftmost pixel magenta |
| Button A | Mute or unmute the speaker |
| Buttons B and C | Volume down or up by 10; the pixels show the level as a blue bar for 1.5 s. Saved as `volume` 3 s after the last press |
| Button D | Dark mode: all NeoPixels off, again to turn them back on |

Every state shown on the pixels also has words on the e-ink screen, so
colour is never the only signal.

Power saving is off as on every board, apart from the e-ink controller's
own sleep between updates (as on the E290): the shared `sdkconfig.defaults`
pins it off and the log shows `Wi-Fi: power save off (WIFI_PS_NONE)`.

Settings read only by this board and the Nanit: `volume` (0 to 100,
default 70; 0 mutes).

### The USB console and Wi-Fi start

The S2's USB console (the ROM's USB CDC) drops off the host for good if
Wi-Fi starts within about the first second after a reset. The firmware
waits until 4 s after boot before joining Wi-Fi. With that wait the
console has stayed up after a chip reset, a software restart and a
watchdog reset. Transmit power made no difference.

### If the USB port is missing or dead

After some restarts over USB, the port used to be missing, or there and
silent, until the board was unplugged; the firmware itself ran normally.
The bootloader and the firmware each start the same USB driver, and when the
computer was still reading the device's description as the firmware took over,
it never got the rest. The firmware now leaves the USB bus for 20 ms first, so
the computer starts again (except after a software restart, which keeps the
connection). A board running older firmware needs to be unplugged once.

In a test that varies how long the bootloader keeps answering, about one
restart in three lost the port without this change, and none of more than 450
with it (2026-12-17, a second board, macOS).

What remains, rarely: a serial tool that connects within about a second of a
restart can fail with `Device not configured`, and twice in that test the port
was there but silent. Both times the next try worked without unplugging.

### If it restarts over and over

After some flashes over USB, a MagTag used to restart about twice a second and
never reach the network, until someone pressed Reset. The startup record
below found why (2026-12-16, one board): ESP-IDF's brownout detector was
stuck at "low" and restarted the chip as soon as it was armed, and that
restart does not reset the detector. The supply was not low: swept through
its eight levels during a loop, the detector read it as fine at the level in
use, and the sweep freed it.

It sticks during the watchdog reset that `esptool` ends with on this chip: read
just before it, the detector says the supply is fine; in the bootloader right
after, "low". Two boards have done it; these readings are from the second,
where it stuck on 23 of 416 restarts. That reset sometimes clears the detector's setting and sometimes leaves it, and all
23 were among those that left it. Turning the detector off before the reset
does not help (10 of 201, against 13 of 215).

The firmware now checks the detector before arming it, and if it already says
"low", takes it through its levels once. With a supply that is really low it
says so again, and the board restarts as ESP-IDF intends. The log has
`startup record: the brownout detector was stuck at "low" and was freed`.
In 12 flashes in a row with this change, the detector was stuck 5 times, was
freed each time, and no start failed.

If a board still restarts over and over, press Reset, or unplug it and plug
it back in, but read the record first.

Nothing the S2 prints before its USB console starts can be seen, so the
firmware keeps a small startup record in memory that survives a restart
(not a power cut or the Reset button). **Before you press Reset**, save what
the bootloader prints about it:

```sh
monitor --seconds 10 --log magtag-restarts.log
grep boot_report magtag-restarts.log
```

It names the step the last start died in (clocks, flash, PSRAM detection,
mapping or test, system start), how many died in a row, the reset reason, and
the panic or the function that restarted the chip, if one did. A start that
succeeds after such failures logs the same as `startup record: ...`. Please add the lines to an issue.

The record is kept by `firmware/asterism-magtag/idf`: a bootloader hook that
prints it, and a component the linker puts in front of ESP-IDF's early
startup calls. A network update does not replace the bootloader, so a board
first flashed before this was added only has the log line until it is
flashed over USB.

## Installing

The MagTag ships with CircuitPython. **Back up first**: copy the
`CIRCUITPY` drive's files somewhere private (`settings.toml` holds your
Wi-Fi password), then put the board in ROM download mode. To do that,
hold **Boot**, press and release **Reset**, then release **Boot**. macOS may
ask whether to allow the new accessory. Then read out the whole flash:

```sh
esptool --chip esp32s2 --port /dev/cu.usbmodem01 --before no-reset --after no-reset read-flash 0 0x400000 magtag-backup.bin
```

Then flash and provision:

```sh
flash magtag --no-provision                        # build and flash with esptool
provision --flasher esptool                        # once it has restarted: settings from firmware/secrets.toml
provision --secrets other.toml --flasher esptool   # or from another file
```

The port changes when the board leaves download mode, so leave
`ESPFLASH_PORT` unset, or point it at the new port before `provision`.

`flash magtag` uses esptool, not espflash, because espflash cannot reset
the S2 into download mode. It writes the bootloader at 0x1000 (the S2's
offset), the partition table, a blank otadata and the app in `ota_0`, then
restarts the board with a watchdog reset (the RTS reset does not restart
the S2). After that, Asterism's own USB console takes over, and a later
flash or `provision` needs no buttons unless the firmware on the board
crashes before USB comes up. In that case use Boot+Reset again.

Firmware updates over the network work as on the other boards. Packages
are for board id `magtag` and chip ESP32-S2 (`asterism-ota-tool` reads the
chip from the image).

To go back to CircuitPython, enter download mode and write the backup at
0x0 (`esptool --chip esp32s2 write-flash 0 magtag-backup.bin`), then copy
the saved files back onto `CIRCUITPY`.

### Flash layout

`firmware/partitions-4mb.csv`: `nvs`, `otadata`, `phy_init` and
`nvs_keys` at the same offsets as `partitions.csv` (so `provision` writes
the same place), then two 1984 KiB app slots. The app is 1974 KiB
(2026-12-21), over 99 % of a slot: about 10 KiB is left, so a new feature may
have to be left out of this board's build, as port mapping and the mesh
listener's settings are. There is no `phrases` partition.

## Verified

On one unit, 2026-12-11, firmware 0.1.0 built from the MagTag pull request (#92), flashed
with esptool (bootloader, partition table and app; later builds as app
only, and once over the web UI's signed update) and provisioned with
`provision --flasher esptool`:

- **Boot:** `Asterism 0.1.0 on Adafruit MagTag`, one core, Bluetooth none,
  PSRAM 2 MB. Internal heap 203 KiB free at boot, 85 KiB after Wi-Fi, node
  and web UI (low-water 53 KiB). Static internal RAM 89.9 KiB.
- **Wi-Fi, node, web UI:** connected, power save off, UDP bound on the
  configured port, web UI answering on port 80. The node thread runs on
  core 0 (the only core) at priority 20 with the task watchdog on.
- **Registration:** HTTPS registration accepted (`registered node …; server
  sees …:<port>`), on a server record of its own with its own IAX port.
- **USB console:** stays up through Wi-Fi start, a chip reset, a software
  restart and a watchdog reset (with the 4 s wait above).
- **E-ink:** full refresh about 2.8 s. By eye through a laptop camera, the
  status screen reads the right way up: registered, the link with its
  direction and node number, the audience.
- **E-ink partial refresh** (2026-12-17, issue #98): about 0.33 s, with a
  waveform the driver loads into the IL0373's LUT registers. Seen by eye
  to update the glass cleanly, with no lasting ghosting and a full
  refresh after every 30 partials.
- **Web UI QR code** (2026-12-18): scanned from the screen with a
  phone camera, it opened the board's config page.
- **Speaker:** a harness client called the node and sent 440, 554, 659 and
  880 Hz tones. The call completed with no watchdog resets (300 frames). A
  laptop microphone heard 554, 659 and 880 Hz in order, quietly. Later, a
  live net over a monitor-only link was heard in person on the speaker,
  quiet, as expected of the small speaker (2026-12-12).
- **NeoPixels:** by eye, during that call, green, green, yellow, red: the
  level meter at full scale.
- **Node link:** the test client sent `*2` for public nodes (monitor only,
  by agreement: nothing was sent to them). The links came up as
  monitor-only and nothing was transmitted; `*1` drops a link. One node
  never brought the link up; the reason was not seen.
- **Flashing:** `flash magtag --no-provision` from download mode (esptool,
  headers kept as built) booted, and the settings in NVS survived it.
- **Buttons:** A, B, C and D, pressed in person: mute, volume down, volume
  up and dark mode all worked.
- **Startup record** (2026-12-16): a test build that aborted 40 starts in a
  row in the PSRAM test was reported by the bootloader on every restart,
  counting 1 to 40 with the step, the reset reason and the abort; the next
  good start logged the same. Only aborts in that step were tried, not
  crashes or hangs.
- **Not yet checked:** the connect and disconnect CW heard in person (the
  laptop microphone could not pick it out of the room), a transceive link
  to a node of our own, a soak run.
