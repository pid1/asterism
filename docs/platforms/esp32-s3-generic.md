# ESP32-S3, generic

**Status: planned.** There is no generic ESP32-S3 firmware crate yet. This is
the build that releases will ship: the core and the published plugins, with no
board-specific display or radio.

## Target hardware

Any ESP32-S3 module or board with:

- 16 MB of flash,
- 8 MB of octal PSRAM (for example an ESP32-S3-WROOM-1-N16R8 module, or the
  ESP32-S3R8 chip),
- USB to the ESP32-S3's own USB Serial/JTAG port, or a USB-to-UART bridge.

## What already applies

The ESP32-S3 settings shared by every board are in the firmware workspace and
were verified on the [Heltec Vision Master E290](heltec-e290.md), which uses
an ESP32-S3R8:

- `firmware/sdkconfig.defaults`: 16 MB quad-I/O flash, 8 MB octal PSRAM in the
  heap, the console on USB Serial/JTAG, ESP-IDF's CA bundle for TLS.
- `firmware/partitions.csv`: two 3 MB app slots for OTA, NVS and NVS keys.
- ESP-IDF v5.5.5 and the esp-idf-svc 0.54 crates (see
  [Development](../development.md#pinned-versions)).

Not verified: boards with quad (rather than octal) PSRAM, boards with less
flash, and boards whose console is on a USB-to-UART bridge (those need
`CONFIG_ESP_CONSOLE_UART_DEFAULT` instead of USB Serial/JTAG).

## Planned

- A `firmware/asterism-esp32s3` crate with the full published feature set:
  node links and client auth, HTTPS registration, DNS node lookup, BLE
  onboarding, the web UI and OTA.
- A CI build on every pull request, and a release image.
