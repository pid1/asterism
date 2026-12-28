# Installation

Asterism is in early development. This page covers two ways onto a board:
flashing a release image with Python alone, or building from source. The
[latest release](https://github.com/pid1/asterism/releases/latest)
carries the generic ESP32-S3 image, which has been verified on an E290 but not yet on a plain
dev kit (see [ESP32-S3, generic](platforms/esp32-s3-generic.md)). Once the firmware is
on the board, the settings can also go in over Bluetooth instead of USB
([Settings over Bluetooth](#settings-over-bluetooth)); flashing itself still
needs USB. If you use an AI coding agent, it can do all of this for you: see
[Install with your AI agent](agent-install.md).

## What you need

- macOS or Linux with Python 3.10 or newer (for a release image), or with
  [Nix](https://nixos.org/download) and [devenv](https://devenv.sh) (to
  build from source);
- a board (see [Platforms](platforms/)) and a USB-C **data** cable. A release
  image needs an ESP32-S3 with 16 MB of flash and 8 MB of octal PSRAM;
- a 2.4 GHz Wi-Fi network name and passphrase;
- your AllStarLink node number, the node's password from the AllStarLink
  portal, and the IAX2 port on the node's server record (4569 unless you
  changed it);
- for calls from outside your network: a UDP port forward on your router to
  the board, on that port. Without it the node still registers and LAN
  callers can reach it.

## Install a release image

A release carries the generic ESP32-S3 firmware as a merged image (flashed at
offset 0x0), the separate bootloader, partition table and app images,
`SHA256SUMS`, and build provenance. You need no Rust toolchain, ESP-IDF or
devenv: provisioning uses `firmware/tools/provision.py` from the release's
source with two pinned Python packages (`requirements-provision.txt`:
esp-idf-nvs-partition-gen 0.4.0, esptool 5.7.0) and their dependencies, all
locked with hashes.

1. Download the release's `asterism-esp32s3-generic-<version>-merged.bin`
   and `SHA256SUMS`, and its source (the "Source code" archive, or `git
   clone --branch v<version> https://github.com/pid1/asterism`). Check the
   download, and optionally its provenance with the GitHub CLI:

   ```sh
   shasum -a 256 -c SHA256SUMS --ignore-missing
   gh attestation verify asterism-esp32s3-generic-<version>-merged.bin --repo pid1/asterism
   ```

2. In the source directory, install the pinned tools into a virtual
   environment:

   ```sh
   python3 -m venv .venv
   .venv/bin/pip install -r firmware/tools/requirements-provision.txt
   ```

3. Flash the merged image at offset 0 (it writes the bootloader, partition
   table and app, and **erases any settings already on the board**):

   ```sh
   .venv/bin/esptool --chip esp32s3 write-flash 0x0 asterism-esp32s3-generic-<version>-merged.bin
   ```

   With espflash instead: `espflash write-bin 0x0 asterism-esp32s3-generic-<version>-merged.bin`.
   Add `--port <port>` to either if you have several boards.

4. Write your settings, from a secrets file you fill in yourself:

   ```sh
   cp firmware/secrets.toml.example firmware/secrets.toml
   chmod 600 firmware/secrets.toml
   $EDITOR firmware/secrets.toml          # Wi-Fi, node number, node password, port
   .venv/bin/python firmware/tools/provision.py
   ```

   `provision.py` builds the NVS image and writes it at 0x9000 with esptool
   (espflash if it is on your PATH; `--flasher esptool` forces esptool). It
   asks on the terminal for anything missing, with hidden input for secrets.

5. Watch it boot: `.venv/bin/python firmware/tools/monitor.py` (Ctrl+C
   quits). See [What a good boot looks like](#what-a-good-boot-looks-like);
   the first line says `on generic ESP32-S3`.

To update a board that is already provisioned, use the web UI's
[Firmware page](updates.md#the-web-uis-firmware-page); the settings stay.
Flashing only the app image at `0x20000`
(`asterism-esp32s3-generic-<version>-app.bin`) also keeps them, but after an
update from the web UI the board may boot from its other app slot and ignore
what you wrote; blank otadata as well (`esptool --chip esp32s3 erase-region
0x19000 0x2000`).

**Spoken announcements (optional; not on the MagTag, whose 4 MB layout
has no `phrases` partition).** Without a phrase bank the node
announces with tones and CW. Asterism ships no voice audio; to build a bank
from your own ASL3 node's sound files, see
[Announcements](announcements.md). With a bank (`phrases.bin`), write it into the `phrases` partition at offset
**0x620000** (256 KiB). From the source directory with the same virtual
environment, which checks the bank first:

```sh
.venv/bin/python firmware/tools/flash_phrases.py phrases.bin
```

or directly: `.venv/bin/esptool --chip esp32s3 write-flash 0x620000 phrases.bin`.
`flash_phrases.py --erase` (or `esptool erase-region 0x620000 0x40000`)
removes it again. Neither the merged image nor the app image touches that
partition, so a bank survives firmware updates and a new board starts with
it erased.

## Build, flash and provision from source

```sh
git clone https://github.com/pid1/asterism && cd asterism
devenv shell
esp-setup                 # once per machine
cp firmware/secrets.toml.example firmware/secrets.toml
chmod 600 firmware/secrets.toml
$EDITOR firmware/secrets.toml   # Wi-Fi, node number, node password, port
flash e290                # or generic, nanit, magtag. Build, flash, then write your settings
monitor --reset           # restart it (through espflash) and watch it boot; Ctrl+C quits
```

The first build downloads and builds ESP-IDF, which takes 10 to 20 minutes.

The Nanit and the MagTag need more the first time (a backup of the stock
flash, and ROM download mode): follow the Installing section of
[Nanit Light & Sound](platforms/nanit-light-and-sound.md#installing) or
[Adafruit MagTag](platforms/adafruit-magtag.md#installing). The MagTag is
flashed with esptool: `flash magtag --no-provision`, then
`provision --flasher esptool`.

You can skip the secrets file: `flash` then asks for what is missing on the
terminal (the passphrase and node password are typed hidden) and offers to
save the answers. See [Configuration](configuration.md) for every setting.

**Security:** the settings live in the board's flash unencrypted. Anyone with
physical access to the board can read your Wi-Fi passphrase and node
password back. You can encrypt them by hardening the
board, with a build you make yourself; it can't be undone
([Security](security.md#hardening)). Release images leave them unencrypted.

| Command | What it does |
|---|---|
| `flash e290`, `flash generic`, `flash nanit`, `flash magtag` | Builds, flashes bootloader, partition table and app (erasing otadata, so it boots what was flashed), then provisions |
| `flash e290 --no-provision` | The same without provisioning: the settings already on the board stay |
| `flash e290 --features display` | The E290 with its e-ink screen (off by default); combines with `--no-provision` |
| `provision` | Writes the settings again without rebuilding or touching the app (MagTag: `provision --flasher esptool`) |
| `flash-phrases <bank>` | Writes an announcement phrase bank into the `phrases` partition (0x620000; not on the MagTag); `--erase` removes it |

## Settings over Bluetooth

Instead of `provision`, the E290, generic and Nanit builds can take their
settings over Bluetooth LE ([how it works](ble-onboarding.md)). The MagTag
has no Bluetooth; use USB. Verified on the E290 built with its screen,
using the reference client (`ble_onboard.py`); the setup page in Chrome and
pairing by button press have not been run yet. The passkey shows on the
E290's screen (built with `--features display`) and scrolls on the Nanit's
clock (`PAIr 123456`); other builds pair by button press. Have it in view
before you connect: there are about 25 seconds to type the passkey.

1. Flash without provisioning (`flash e290 --features display
   --no-provision`, `flash nanit --no-provision`, or a release image), or
   erase the settings. A board without settings advertises as
   `Asterism-XXXX` until it is set up. On a configured board, hold the
   button for 3 seconds (E290: the button that is not BOOT; Nanit: the top
   button; generic: the one set by `button_gpio`) to open a 5-minute window.
2. Open the [setup page](setup/index.html) in Chrome or Edge (Android,
   Windows, macOS, Linux, ChromeOS; it must be served over https), or run
   `firmware/tools/ble_onboard.py setup` (see the profile page).
3. Pair: type the passkey from the E290's screen or the Nanit's clock, or,
   on a build without one, press its button once when asked.
4. Enter the Wi-Fi network, passphrase, node number and node password, and
   save. The board checks them, stores them, restarts, and the page shows
   whether Wi-Fi joined and registration worked.

iPhone and iPad: Safari has no Web Bluetooth, so use USB provisioning (or
the planned native app).

On a board that pairs by button press, anyone within Bluetooth range
during the window could intercept what you send; see
[Security](security.md#bluetooth-onboarding).

## What a good boot looks like

From `monitor` (addresses shortened):

```
I (732) asterism_e290: config (from NVS): DeviceConfig { wifi_ssid: "set", wifi_pass: "set", node_number: Some("123456"), node_password: "set", iax_port: 4569, ... }
I (5916) asterism_platform_esp32::wifi: Wi-Fi: connected, IP 192.168.x.x gateway 192.168.x.x
I (5921) asterism_platform_esp32::node: node 123456: UDP bound on 0.0.0.0:4569
I (10943) asterism_platform_esp32::registration: registration: registered node 123456; server sees 203.0.113.x:4569 refresh 179 s (next in 179 s)
```

The server-perceived address is your router's public address. A few minutes
after the first registration, `dig +short TXT 123456.nodes.allstarlink.org`
(with your node number) shows that address and the port.

The next lines say which callers the node accepts and how it finds other
nodes:

```
I (4936) asterism_platform_esp32: links: DNS lookup under nodes.allstarlink.org; no link_allowlist
I (4937) asterism_platform_esp32: auth: asl-public + asl-node (radio, source IP checked, same-NAT rule on); inbound node links: link_allowlist unset, deny none, allow any; client accounts: none
```

## Linking to another node

Links are placed with DTMF commands (`*3<node>` transceive, `*2<node>`
monitor, `*1<node>` disconnect, `*76` disconnect all, `*70` status) from a
client allowed to command: a client account with `may_command = "true"`
(see [Configuration](configuration.md#client-accounts)).
To try links safely, set `link_allowlist` to your own other node first, so
nothing can link anywhere else. A successful link looks like this (the
other node's number shown as 123456):

```
I (120574) asterism_platform_esp32: link leg3755 to node 123456 at 203.0.113.x:4569 role=Transceive: connecting
I (120631) asterism_platform_esp32: leg up leg3755 from 203.0.113.x:4569 kind=Node role=Transceive user="radio" calling="123456" name=""
I (120675) asterism_platform_esp32: text leg3755 "!NEWKEY1!"
```

Other nodes link in by their own command (on ASL3: `rpt fun <their node>
*3<your node>`); the board accepts them when their DNS record matches the
address they call from.

## Choosing the port

With several boards in one serial session, set the port first:

```sh
export ESPFLASH_PORT=/dev/cu.usbmodem1101   # macOS example; Linux: /dev/ttyACM0
```

On ESP32-S3 boards whose USB-C goes to the chip's own USB Serial/JTAG port
(the E290 does), espflash resets the board into its bootloader by itself; no
buttons needed. The MagTag (ESP32-S2) is different: `flash magtag` restarts
it with esptool, but `monitor --reset` cannot, so press Reset instead; if
it does not answer at all, put it in download mode (hold Boot, press and
release Reset, release Boot).

## Troubleshooting

| What you see | What to do |
|---|---|
| The first `flash` of a new board fails with "Error while connecting to device" | Firmware that ships on some boards (Meshtastic, for example) presents its own USB serial port, and when espflash resets the chip into its bootloader the port comes back under a different name. Run `flash` again, with `ESPFLASH_PORT` set to the new name (`ls /dev/cu.usbmodem*`). If it still will not connect: hold BOOT, press and release RST, release BOOT, and run `flash` again |
| `espflash monitor` prints "waiting for download" and nothing more | On macOS it restarts the ESP32-S3 into its ROM download mode. Use `monitor` instead |
| `config: not provisioned (no Wi-Fi settings in NVS)` | The board has no settings (new, or erased). Run `provision` |
| `Wi-Fi: not connected at start (… reason 201 (the network was not found))` | The network name is wrong, the access point is off, or it is 5 GHz only (the boards are 2.4 GHz). The node starts anyway and keeps trying; fix `firmware/secrets.toml` and run `provision` if the name is wrong |
| `… reason 15` or `204` `(the passphrase was rejected …)` | Wrong passphrase. Fix it in `firmware/secrets.toml` and run `provision` |
| `Wi-Fi: address changed a -> b` | Your router gave the board a new address, so a port forward to the old one no longer reaches it. Give the board a DHCP reservation in the router ([Networking](networking.md)) |
| `registration: failed (...)` | `HTTP status` or `server refused`: check the node password and that `iax_port` matches the server record in the portal. `transport`: no internet or DNS from the board. The node keeps retrying (5 s, doubling to 5 min) |
| `provision: error: ESP-IDF's NVS partition generator was not found` | Run `provision.py` with the Python where you installed `requirements-provision.txt` (`.venv/bin/python`), or, in devenv, run `build-firmware` once; embuild installs ESP-IDF's Python tools |
| A generic board restarts in a loop with `Failed to init external RAM!` or `Detected size(…) smaller than the size in the binary image header` | The board does not have 8 MB of octal PSRAM and 16 MB of flash; the generic image does not support it (see [ESP32-S3, generic](platforms/esp32-s3-generic.md)) |
| A generic board shows nothing on its serial port | You are on a USB-to-UART bridge port (labelled UART on a DevKitC); the log is on the ESP32-S3's own USB port |
| `provision: error: missing ... and no terminal to ask on` | Run `provision` in a terminal, or add the keys to `firmware/secrets.toml` |
| `command *3… refused: node … not found` | The node has no AllStarLink DNS record (not registered), or the DNS query failed (`status: dns … failed N`). With `(not in link_allowlist)`, the allowlist blocked it |
| `config: link_allowlist must be comma-separated node numbers` | Fix `link_allowlist` in `firmware/secrets.toml` and run `provision` |
| A link to a node on your own network never comes up (`leg down …: not answered in time`) | Without a table entry the board reaches nodes by their public address, so your router must support NAT loopback (hairpinning). Add the other node's LAN address to `nodes` in `firmware/secrets.toml` and run `provision` (see [Configuration](configuration.md#the-static-node-table)) |

## Erasing a board

```sh
espflash erase-flash                       # or: .venv/bin/esptool --chip esp32s3 erase-flash
```

On the MagTag, use download mode (Boot+Reset) and
`esptool --chip esp32s2 erase-flash`.

This removes the firmware and every setting, including the Wi-Fi passphrase
and node password. Do it before giving a board away.
