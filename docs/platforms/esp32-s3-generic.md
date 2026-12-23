# ESP32-S3, generic

**Status: builds in CI; verified on E290 hardware (0.1.1 release image,
2026-12-22); not yet run on a plain ESP32-S3 dev kit.** On a Heltec Vision Master E290 (an ESP32-S3R8
with 16 MB flash, so the hardware this build targets, without using its
display or radio) it booted, registered, passed TOK-02, CLI-01 and
HAR-CALL-01, bridged two clients and ran a 5-minute soak with no late ticks
(see [Verified](#verified) and the [tested-hardware chart](README.md#tested-hardware)).
A DevKitC-class board or a WROOM module has not been tried. The table of
what happens on other flash and PSRAM configurations below is still what
ESP-IDF's startup code says, not something observed.

Firmware crate: `firmware/asterism-esp32s3-generic` (`build-firmware
generic`, `flash generic`). This is the build that releases ship: the core
and the published plugins, with no display, no radio and no board-specific
pins.

## Target hardware

Any ESP32-S3 board or module with **all** of:

- 16 MB of flash,
- 8 MB of **octal** PSRAM (for example an ESP32-S3-WROOM-1-N16R8 module, an
  N16R8 DevKitC-class board, or the ESP32-S3R8 chip with 16 MB of flash),
- USB to the ESP32-S3's own USB Serial/JTAG port (on a DevKitC, the port
  labelled USB), where the console is.

Only that configuration is supported. What happens otherwise, from ESP-IDF
v5.5.6's startup code (none of it tried on a board):

| Board | What happens |
|---|---|
| Quad PSRAM (for example N8R2, N16R2) or no PSRAM | The firmware is built for octal PSRAM, and PSRAM is required: ESP-IDF logs `Failed to init external RAM!` and aborts, and the board restarts in a loop. A quad-PSRAM build would need `CONFIG_SPIRAM_MODE_QUAD` instead of `CONFIG_SPIRAM_MODE_OCT` |
| Less than 16 MB of flash | The images say 16 MB: ESP-IDF logs `Detected size(…) smaller than the size in the binary image header(16384k)` and aborts, in a loop. The partition layout itself ends at 6.4 MB |
| More than 16 MB of flash | ESP-IDF warns and uses the first 16 MB |
| Console on a USB-to-UART bridge only | The node runs, but its log goes to the USB Serial/JTAG port, so you see nothing on the bridge's port. Such a board would need `CONFIG_ESP_CONSOLE_UART_DEFAULT` |

These settings are shared with the E290 (one `firmware/sdkconfig.defaults`
and one `firmware/partitions.csv` serve every board crate; no overlay is
needed for this board).

## Status

| Feature | Status |
|---|---|
| Firmware builds (`build-firmware generic`, clippy) | In CI on every pull request |
| Image holds no credentials | Checked by `build-firmware`, and the check's self-test plants dummy credentials and must catch them |
| Merged release image, checksums, build provenance | Release workflow (`.github/workflows/release.yml`); latest release [0.1.1](https://github.com/pid1/asterism/releases/tag/v0.1.1), 2026-12-22 |
| Boot, Wi-Fi, NVS settings, registration | Verified on E290 hardware, from `flash generic` and from the merged image installed without the toolchain |
| Client calls, two-client bridge, `*70` | Verified on E290 hardware |
| Node links | Same code as the E290 build, where they are verified; **not run with this image** |
| Optional status LED (`status_led_gpio`) | Not run on hardware (the E290's LED is on GPIO 45, which this build does not allow) |
| Conformance (TOK-02, CLI-01, HAR-CALL-01) | Pass on E290 hardware; **not run on a plain dev kit** |
| Bluetooth LE onboarding: pairing by button press; optional button (`button_gpio`), optional window after every power-on (`ble_boot_window`) | Built; **not yet run on hardware** ([profile](../ble-onboarding.md)) |
| Signed updates | From the 0.1.0 release to the 0.1.1 release with `ota_url`: verified on E290 hardware. Fetching from GitHub: **not tried** |
| Web UI's settings and Firmware pages | Built (the same plugin as the E290, verified there); **not run with this image** |

## What it runs

The same as the E290: auth chain `asl-public` + `asl-node` (with the
inbound node lists) + `iaxclient` with the client accounts, HTTPS registration (`reg-asl-http`), AllStarLink DNS
node lookup (`lookup-asl-dns`), DTMF link commands. Settings come from NVS,
written by `provision` (see [Configuration](../configuration.md)).

It drives no pins. A plain LED (lit when the pin is high) on a free GPIO can
be turned on as a heartbeat with `status_led_gpio` (allowed: 1, 2, 4 to 18,
21, 38 to 42, 47, 48). The addressable RGB LED on Espressif's DevKitC boards
is not supported (it needs a data protocol, not a level). Without
`status_led_gpio` and `button_gpio` the firmware never touches a GPIO.

A button to ground on `button_gpio` (GPIO0, the BOOT button on most boards,
or any GPIO allowed for the LED) opens a Bluetooth onboarding window with a
3-second press and admits a client with a short one. Without a button, a
configured board listens on Bluetooth only with `ble_boot_window = "true"`
(5 minutes after each power-on); a board with no settings always does. See
[Bluetooth LE onboarding](../ble-onboarding.md).

## Installing

From a release, with Python 3.10 or newer and no Rust toolchain, in the
release's source (full steps, checksums and provenance in
[Installation](../installation.md#install-a-release-image)):

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-provision.txt
.venv/bin/esptool --chip esp32s3 write-flash 0x0 asterism-esp32s3-generic-<version>-merged.bin
cp firmware/secrets.toml.example firmware/secrets.toml && chmod 600 firmware/secrets.toml
$EDITOR firmware/secrets.toml
.venv/bin/python firmware/tools/provision.py
.venv/bin/python firmware/tools/monitor.py
```

From source: `flash generic`, as in
[Installation](../installation.md#build-flash-and-provision-from-source).

### Images and offsets

| File | Flash at | What it is |
|---|---|---|
| `asterism-esp32s3-generic-<version>-merged.bin` | `0x0` | Bootloader + partition table + app, about 2.2 MB. Also fills NVS (`0x9000`) and `otadata` with 0xFF, so a fresh install erases the settings |
| `asterism-esp32s3-generic-<version>-app.bin` | `0x20000` (`ota_0`) | The app alone; keeps the settings |
| `asterism-esp32s3-generic-<version>-bootloader.bin` | `0x0` | ESP-IDF v5.5.6 bootloader |
| `asterism-esp32s3-generic-<version>-partition-table.bin` | `0x8000` | `firmware/partitions.csv` |

`build-firmware generic` writes the same files under
`firmware/target/xtensa-esp32s3-espidf/release/` (`asterism-esp32s3-generic-merged.bin`,
`asterism-esp32s3-generic.bin`, `bootloader.bin`, `partitions.bin`).

## Verified

On a host, without a board (2026-11-30):

- `build-firmware generic` and `check-firmware` pass; the merged image holds
  the bootloader at 0x0, the partition table at 0x8000 and the app at
  0x20000, and esptool 5.6.0's `image-info` reads the app image as a valid
  ESP32-S3 image (QIO, 80 MHz, 16 MB) and the merged image as a valid
  bootloader image.
- `provision.py --no-flash` from a plain Python virtual environment with only
  `requirements-provision.txt` installed builds an NVS image byte-identical
  to the one the devenv `provision` builds, and ESP-IDF's `nvs_tool.py`
  reads it back with every key and a good CRC.

On hardware, 2026-11-30: a Heltec Vision Master E290 (ESP32-S3R8 rev v0.2,
16 MB flash, 8 MB octal PSRAM), firmware 0.1.0 at commit e6d21e1, the
board's normal settings (a registered node on UDP 4570). Node number and
addresses replaced.

Installed two ways: `flash generic` (espflash: bootloader, partition table
and app), and, as a release would be, the merged image at 0x0 with
`.venv/bin/esptool --chip esp32s3 write-flash 0x0 …-merged.bin` from a fresh
virtual environment (Homebrew Python 3.15, `requirements-provision.txt`
only), then `.venv/bin/python firmware/tools/provision.py` (esptool wrote
NVS; no espflash on the PATH) and `.venv/bin/python firmware/tools/monitor.py`.
Both came up registered; the steps behaved as written in
[Installation](../installation.md#install-a-release-image).

```
I (26) boot.esp32s3: SPI Flash Size : 16MB
I (257) esp_psram: Found 8MB PSRAM device
I (697) asterism_esp32s3_generic: Asterism 0.1.0 on generic ESP32-S3 (16 MB flash, 8 MB octal PSRAM)
I (698) asterism_esp32s3_generic::sysinfo: Chip: ESP32-S3 rev v0.2, 2 cores, Wi-Fi: yes, BLE: yes
I (698) asterism_esp32s3_generic::sysinfo: PSRAM: 8 MB initialised
I (4942) asterism_platform_esp32::wifi: Wi-Fi: connected, IP 192.168.x.x gateway 192.168.x.x
I (4948) asterism_platform_esp32::node: node 123456: UDP bound on 192.168.x.x:4570
I (7987) asterism_platform_esp32::registration: registration: registered node 123456; server sees 203.0.113.x:4570 refresh 179 s (next in 179 s)
```

| Test | Result |
|---|---|
| Conformance from a Mac on the LAN | TOK-02, CLI-01, HAR-CALL-01 pass; AUTH-00 skipped (needs a build without auth) |
| Two aslcall clients (Pocket Shack's IAX stack, MD5) | Both connected at once and saw each other in the link list; a 3 s 1 kHz tone from one reached the other (30 of 30 active 100 ms windows dominated by 1 kHz); the board's jitter buffer: 150 received, 0 late, 0 lost |
| `*70` from a client | `command *70 from leg…: node 123456: TDTMFTEST-P` |
| Five-minute soak: two clients, a 2 s tone every 30 s | 18 000 ticks, 0 later than 5 ms, worst 1.5 ms since boot, 0 skipped; retransmissions 0 / 0; send errors 0; listener received 10 of 10 tones (1091 frames); internal heap low-water 173 KiB free of 371 KiB (197 KiB used at peak), PSRAM low-water 8056 KiB; least free stack: node 6.3 KB, register 7.6 KB, main 4.6 KB |

The heap figures match the E290 build's under the same load: the two
images differ only in the board crate.

From the release workflow's files, 2026-12-19: the workflow run by hand
(`workflow_dispatch`, a dry run of the tag build, signed with the public
development key) at commit 4643ef4. Its `SHA256SUMS` matched all seven
files. The merged image (`asterism-esp32s3-generic-0.1.0-merged.bin`) was
written at 0x0 of the same E290 with `espflash write-bin`, then `provision`
wrote the board's normal settings. The node came up as board "generic
ESP32-S3 (16 MB flash, 8 MB octal PSRAM)", version 0.1.0, registered, and
from a Mac on the LAN TOK-02, CLI-01 and HAR-CALL-01 passed (AUTH-00
skipped, as above).

From the 0.1.0 release, 2026-12-21: the tag run's files, signed with the
release key (commit 14b48a6), before they were published. All seven files
matched `SHA256SUMS` and had valid build provenance for the tag. The merged
image was written to the same E290 and provisioned the same way; it
registered and passed TOK-02, CLI-01 and HAR-CALL-01 (AUTH-00 skipped, as
above).

0.1.1 before its release, 2026-12-22: a local `build-firmware generic` of the
version bump, flashed to the same E290 over its settings. It registered and
passed the same three tests.

From the 0.1.1 release, 2026-12-22: the tag run's files, signed with the
release key (commit ecf58ca). All seven files matched `SHA256SUMS` and had
valid build provenance for the tag. Both ways to install it were tried on the
same E290, and after each it registered and passed the same three tests:

- **As an update.** The board was given the 0.1.0 release's merged image and
  its settings, with `ota_url` naming a computer on the same network. It
  fetched the 0.1.1 package, accepted its signature, installed it in about 47
  seconds, restarted, passed its self-test and kept its settings.
- **As a fresh install.** The merged image, then `provision`.
