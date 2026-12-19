**Experimental.** Asterism is in early development. This release is the
generic ESP32-S3 firmware built from commit @COMMIT@. The release
workflow's images were flashed and tested on a Heltec Vision Master E290
(the same 16 MB flash and 8 MB PSRAM) from an earlier commit: they
registered and passed the call-token, client and call conformance tests.
These exact images build in CI and have not been flashed, and the build has
not been run on a plain ESP32-S3 dev kit. See
[docs/platforms](https://github.com/pid1/asterism/tree/v@VERSION@/docs/platforms).

## Read before you flash

- **Stored credentials are not encrypted.** Your Wi-Fi passphrase and
  node password are written to the board's flash in plain form. Anyone with
  physical access to the board can read them back. Erase the board
  (`esptool --chip esp32s3 erase-flash`) before giving it away. These images
  burn no eFuses; flash encryption and encrypted settings are an opt-in,
  irreversible step you build yourself (`harden`, docs/security.md).
- **Updates are signed; the images you flash over USB are not checked by
  the board.** `asterism-esp32s3-generic-ota.bin` is the update package a
  running board installs over the air (or that you upload): its manifest is
  signed with the project's release key, and the board refuses packages not
  signed with the key it was built with. That is an app-level check, not
  Secure Boot, and no eFuses are burned. There is no flash encryption.
  Check the SHA-256 sums below
  and the build provenance (`gh attestation verify <file> --repo
  pid1/asterism`) before flashing.
- **No credentials are in the images.** Settings are written to the board
  after flashing, so the image is the same for everyone. CI checks the images
  for credentials, and checks that the check works by planting dummy ones.

## Supported

- ESP32-S3 boards with **16 MB of flash and 8 MB of octal PSRAM**, for
  example an ESP32-S3-WROOM-1-N16R8 module or an N16R8 DevKitC-class board.
- Console and flashing over the ESP32-S3's own USB port (USB Serial/JTAG;
  the port labelled USB on a DevKitC).
- macOS and Linux for flashing and provisioning (Python 3.10 or newer).

## Not supported

- Boards with quad (rather than octal) PSRAM, or with no PSRAM. ESP-IDF's
  startup code stops at boot ("Failed to init external RAM!") and the board
  restarts, over and over. (From the ESP-IDF source; not tried on a board.)
- Boards with less than 16 MB of flash. ESP-IDF stops at boot ("Detected
  size ... smaller than the size in the binary image header") and the board
  restarts, over and over. (Likewise not tried.)
- Seeing the console through a USB-to-UART bridge (the port labelled UART on
  a DevKitC): the firmware's log only appears on the USB port. (Flashing
  through the UART port should work, as the chip's ROM bootloader listens
  there too; not tried.)
- The DevKitC's addressable RGB LED. A plain LED on a free GPIO can be used
  as a status LED (`status_led_gpio`).
- The E290 build is not part of the release; build it from source.
- Planned and not in this release: BLE onboarding, the web UI (the page
  that uploads updates and turns on automatic updates), Secure Boot.
  Automatic updates are off by default; with them off the board never
  contacts GitHub on its own.

## What it does

Joins Wi-Fi, registers your node with AllStarLink over HTTPS, accepts IAX2
clients (AllStarLink web-transceiver logins checked with AllStarLink's token
service, and an optional LAN test client) into a bridge, finds other nodes in
AllStarLink DNS and links to them on DTMF commands. Auth plugins:
`asl-public`, `asl-node`, `iaxclient`.

## Files

| File | Flash at | What it is |
|---|---|---|
| `asterism-esp32s3-generic-@VERSION@-merged.bin` | `0x0` | Bootloader, partition table and app in one image. **A fresh install: it also erases the settings on the board** |
| `asterism-esp32s3-generic-@VERSION@-app.bin` | `0x20000` | The app alone: an update that keeps the settings |
| `asterism-esp32s3-generic-@VERSION@-bootloader.bin` | `0x0` | ESP-IDF v5.5.6 second-stage bootloader |
| `asterism-esp32s3-generic-@VERSION@-partition-table.bin` | `0x8000` | Partition table |
| `asterism-esp32s3-generic-@VERSION@.elf` | not flashed | The app with symbols, for decoding backtraces |
| `asterism-esp32s3-generic-ota.bin` | not flashed | The signed update package (manifest + app) a running board installs; the name has no version so a board can fetch the latest |
| `asterism-esp32s3-generic-@VERSION@-ota.manifest` | not flashed | That package's 184-byte signed manifest, for inspection (`asterism-ota-tool inspect`) |
| `SHA256SUMS` | | SHA-256 of every file |

## Install

No Rust toolchain is needed. In the source of this release (the "Source
code" archive below, or `git clone --branch v@VERSION@
https://github.com/pid1/asterism`):

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-provision.txt
.venv/bin/esptool --chip esp32s3 write-flash 0x0 asterism-esp32s3-generic-@VERSION@-merged.bin
cp firmware/secrets.toml.example firmware/secrets.toml && chmod 600 firmware/secrets.toml
# edit firmware/secrets.toml in your own editor, then:
.venv/bin/python firmware/tools/provision.py
.venv/bin/python firmware/tools/monitor.py
```

The full steps are in
[docs/installation.md](https://github.com/pid1/asterism/blob/v@VERSION@/docs/installation.md).
