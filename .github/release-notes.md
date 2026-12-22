**Experimental.** Asterism is in early development. This release is the generic ESP32-S3 firmware built from commit @COMMIT@. The previous release's images were flashed and tested on a Heltec Vision Master E290 (the same 16 MB flash and 8 MB PSRAM): they registered and passed the call-token, client and call conformance tests. These exact images build in CI and have not been flashed, and the build has not been run on a plain ESP32-S3 dev kit. See [docs/platforms](https://github.com/pid1/asterism/tree/v@VERSION@/docs/platforms).

## What's new in 0.1.1

- **Faster first reply on your own network.** After five quiet minutes, the board had forgotten the network address of a client on your LAN and had to look it up before it could answer. Over 53 calls on an E290 the first reply typically took 92 ms, and 910 ms at worst. The board now remembers its last six callers for a day: over 40 calls it typically took 10 ms, and 21 ms at worst ([#148](https://github.com/pid1/asterism/pull/148)).
- **Clearer web UI help** on what to do when a wrong Wi-Fi setting takes the node off the network.

New in the source but not in these images: on a Heltec E290 you build yourself, the node can listen to one MeshCore or Meshtastic channel and read its messages aloud ([Mesh messages](https://github.com/pid1/asterism/blob/v@VERSION@/docs/mesh.md)).

**Updating from 0.1.0** keeps your settings. In the web UI, change the admin password if you haven't, then use **Fetch and install** on the Firmware page. This is the first release a board can update to that way, so keep a USB cable handy. Over USB, on a board that has never been updated over the network: `.venv/bin/esptool --chip esp32s3 write-flash 0x20000 asterism-esp32s3-generic-@VERSION@-app.bin`.

## Read before you flash

- **Change the web UI's admin password first.** Once the board is on your network it serves a web UI on port 80, with the admin password `asterism` on every board. Until you change it, anyone on your network can change the node's settings, and firmware updates from the web UI are refused. Open `http://<address>/`, log in and choose a new one under **Password**, or set `web_admin_password` before you provision. `webui = "false"` turns the web UI off.
- **A board with no settings listens for Bluetooth setup** from power-on until it is set up. With no button configured, the first device in Bluetooth range to pair can write its settings, and someone nearby could read the Wi-Fi passphrase and node password you send. Set the board up over USB if you don't trust everyone in range. Once set up, it listens for 5 minutes after settings are sent over Bluetooth, and otherwise only if you turn that on (`button_gpio`, `ble_boot_window`).
- **Stored credentials are not encrypted.** Your Wi-Fi passphrase and node password are written to the board's flash in plain form. Anyone with physical access to the board can read them back. Erase the board (`esptool --chip esp32s3 erase-flash`) before giving it away. These images burn no eFuses; flash encryption and encrypted settings are an opt-in, irreversible step you build yourself (`harden`, docs/security.md).
- **Updates are signed; the images you flash over USB are not checked by the board.** `asterism-esp32s3-generic-ota.bin` is the update package a running board installs over the air (or that you upload): its manifest is signed with the project's release key, and the board refuses packages not signed with the key it was built with. That is an app-level check, not Secure Boot, and no eFuses are burned. There is no flash encryption. Check the SHA-256 sums below and the build provenance (`gh attestation verify <file> --repo pid1/asterism`) before flashing.
- **No credentials are in the images.** Settings are written to the board after flashing, so the image is the same for everyone. CI checks the images for credentials, and checks that the check works by planting dummy ones.

## Supported

- ESP32-S3 boards with **16 MB of flash and 8 MB of octal PSRAM**, for example an ESP32-S3-WROOM-1-N16R8 module or an N16R8 DevKitC-class board.
- Console and flashing over the ESP32-S3's own USB port (USB Serial/JTAG; the port labelled USB on a DevKitC).
- macOS and Linux for flashing and provisioning (Python 3.10 or newer).

## Not supported

- Boards with quad (rather than octal) PSRAM, or with no PSRAM. ESP-IDF's startup code stops at boot ("Failed to init external RAM!") and the board restarts, over and over. (From the ESP-IDF source; not tried on a board.)
- Boards with less than 16 MB of flash. ESP-IDF stops at boot ("Detected size ... smaller than the size in the binary image header") and the board restarts, over and over. (Likewise not tried.)
- Seeing the console through a USB-to-UART bridge (the port labelled UART on a DevKitC): the firmware's log only appears on the USB port. (Flashing through the UART port should work, as the chip's ROM bootloader listens there too; not tried.)
- The DevKitC's addressable RGB LED. A plain LED on a free GPIO can be used as a status LED (`status_led_gpio`).
- The E290 build is not part of the release; build it from source.
- A radio. This build is a node without one: clients and links only.
- Bluetooth setup from an iPhone or iPad: Safari has no Web Bluetooth.
- Secure Boot and flash encryption in these images. Both are opt-in and irreversible, and need a build you make yourself ([Security](https://github.com/pid1/asterism/blob/v@VERSION@/docs/security.md#hardening)).

## Not tested yet

- Bluetooth setup on this build. It is verified on the E290 build with a screen, which pairs with a passkey; this build has no screen and pairs without one. The setup page in Chrome has not been tried either.
- The web UI, updates and node links on this build. They are the same code as the E290 build, where they are verified.
- Fetching an update from GitHub, by hand or automatically.

## What it does

Joins Wi-Fi, registers your node with AllStarLink over HTTPS, accepts IAX2 clients (AllStarLink web-transceiver logins checked with AllStarLink's token service, and an optional LAN test client) into a bridge, finds other nodes in AllStarLink DNS and links to them on DTMF commands. Auth plugins: `asl-public`, `asl-node`, `iaxclient`.

It is set up over USB or Bluetooth, and has a web UI on your local network for status, links, settings and firmware updates. It announces status and link changes with tones and CW, or with speech built from your own ASL3 node's sound files.

Off unless you turn them on: automatic updates (with them off, the board never contacts GitHub on its own), port forwarding set up on your router (`port_mapping`), and status reports to the AllStarLink stats service (`statpost`).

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

No Rust toolchain is needed. In the source of this release (the "Source code" archive below, or `git clone --branch v@VERSION@ https://github.com/pid1/asterism`):

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-provision.txt
.venv/bin/esptool --chip esp32s3 write-flash 0x0 asterism-esp32s3-generic-@VERSION@-merged.bin
cp firmware/secrets.toml.example firmware/secrets.toml && chmod 600 firmware/secrets.toml
# edit firmware/secrets.toml in your own editor, then:
.venv/bin/python firmware/tools/provision.py
.venv/bin/python firmware/tools/monitor.py
```

The full steps are in [docs/installation.md](https://github.com/pid1/asterism/blob/v@VERSION@/docs/installation.md).
