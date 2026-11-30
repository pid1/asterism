# ESP32-S3, generic

**Status: builds in CI; hardware verification pending.** This firmware has
not been run on a real board yet. Under this project's definition of
[supported](README.md), a platform needs a hardware conformance pass, so this
one is not supported yet. Everything below about behavior on a board is what
the code and ESP-IDF's settings say, not something observed.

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
v5.5.5's startup code (none of it tried on a board):

| Board | What happens |
|---|---|
| Quad PSRAM (for example N8R2, N16R2) or no PSRAM | The firmware is built for octal PSRAM, and PSRAM is required: ESP-IDF logs `Failed to init external RAM!` and aborts, and the board restarts in a loop. A quad-PSRAM build would need `CONFIG_SPIRAM_MODE_QUAD` instead of `CONFIG_SPIRAM_MODE_OCT` |
| Less than 16 MB of flash | The images say 16 MB: ESP-IDF logs `Detected size(…) smaller than the size in the binary image header(16384k)` and aborts, in a loop. The partition layout itself ends at 6.1 MB |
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
| Merged release image, checksums, build provenance | Release workflow (`.github/workflows/release.yml`); no release published yet |
| Boot, Wi-Fi, NVS settings, registration, calls, links | Same core, platform crate and plugins as the [E290](heltec-e290.md), where they are verified on hardware. **Not run on a generic board yet** |
| Optional status LED (`status_led_gpio`) | Not run on hardware |
| Conformance (TOK-02, CLI-01, HAR-CALL-01) on a generic board | Pending |
| BLE onboarding, web UI, OTA | Planned |

## What it runs

The same as the E290: auth chain `asl-public` + `asl-node` + the optional
`iaxclient` test client, HTTPS registration (`reg-asl-http`), AllStarLink DNS
node lookup (`lookup-asl-dns`), DTMF link commands. Settings come from NVS,
written by `provision` (see [Configuration](../configuration.md)).

It drives no pins. A plain LED (lit when the pin is high) on a free GPIO can
be turned on as a heartbeat with `status_led_gpio` (allowed: 1, 2, 4 to 18,
21, 38 to 42, 47, 48). The addressable RGB LED on Espressif's DevKitC boards
is not supported (it needs a data protocol, not a level). Without
`status_led_gpio` the firmware never touches a GPIO.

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
| `asterism-esp32s3-generic-<version>-merged.bin` | `0x0` | Bootloader + partition table + app, about 1.5 MB. Also fills NVS (`0x9000`) and `otadata` with 0xFF, so a fresh install erases the settings |
| `asterism-esp32s3-generic-<version>-app.bin` | `0x20000` (`ota_0`) | The app alone; keeps the settings |
| `asterism-esp32s3-generic-<version>-bootloader.bin` | `0x0` | ESP-IDF v5.5.5 bootloader |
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

On hardware: nothing yet. To be recorded here, with the board and module,
when a generic board has been flashed from the release files, provisioned,
and has passed TOK-02, CLI-01 and HAR-CALL-01.
