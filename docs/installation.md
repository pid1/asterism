# Installation

Asterism is in early development and there are no release images yet. This
page covers flashing a development build onto a supported board and putting
your settings on it. Installing a released image from a browser or from your
phone is planned. If you use an AI coding agent, it can do all of this for
you: see [Install with your AI agent](agent-install.md).

## What you need

- macOS or Linux with [Nix](https://nixos.org/download) and
  [devenv](https://devenv.sh);
- a supported board (see [Platforms](platforms/)) and a USB-C **data** cable;
- a 2.4 GHz Wi-Fi network name and passphrase;
- your AllStarLink node number, the node's password from the AllStarLink
  portal, and the IAX2 port on the node's server record (4569 unless you
  changed it);
- for calls from outside your network: a UDP port forward on your router to
  the board, on that port. Without it the node still registers and LAN
  callers can reach it.

## Flash and provision

```sh
git clone https://github.com/pid1/asterism && cd asterism
devenv shell
esp-setup                 # once per machine
cp firmware/secrets.toml.example firmware/secrets.toml
chmod 600 firmware/secrets.toml
$EDITOR firmware/secrets.toml   # Wi-Fi, node number, node password, port
flash e290                # build, flash, then write your settings to the board
monitor                   # restart it and watch it boot; Ctrl+C quits
```

The first build downloads and builds ESP-IDF, which takes 10 to 20 minutes.

You can skip the secrets file: `flash` then asks for what is missing on the
terminal (the passphrase and node password are typed hidden) and offers to
save the answers. See [Configuration](configuration.md) for every setting.

**Security:** the settings live in the board's flash unencrypted. Anyone with
physical access to the board can read your Wi-Fi passphrase and node
password back. Encrypted storage is planned for release builds.

| Command | What it does |
|---|---|
| `flash e290` | Builds, flashes bootloader, partition table and app, then provisions |
| `flash e290 --no-provision` | Flashes the app only; the settings already on the board stay |
| `provision` | Writes the settings again without rebuilding or touching the app |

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
I (4937) asterism_platform_esp32: auth: asl-public + asl-node (radio, source IP checked, from any node); no test client
```

## Linking to another node

Links are placed with DTMF commands (`*3<node>` transceive, `*2<node>`
monitor, `*1<node>` disconnect, `*76` disconnect all, `*70` status) from a
client allowed to command: today the LAN test client with
`test_may_command = "true"` (see [Configuration](configuration.md#node-links-and-dns-commands)).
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
buttons needed.

## Troubleshooting

| What you see | What to do |
|---|---|
| The first `flash` of a new board fails with "Error while connecting to device" | Firmware that ships on some boards (Meshtastic, for example) presents its own USB serial port, and when espflash resets the chip into its bootloader the port comes back under a different name. Run `flash` again, with `ESPFLASH_PORT` set to the new name (`ls /dev/cu.usbmodem*`). If it still will not connect: hold BOOT, press and release RST, release BOOT, and run `flash` again |
| `espflash monitor` prints "waiting for download" and nothing more | On macOS it restarts the ESP32-S3 into its ROM download mode. Use `monitor` instead |
| `config: not provisioned (no Wi-Fi settings in NVS)` | The board has no settings (new, or erased). Run `provision` |
| `Wi-Fi bring-up failed` and a restart 30 s later | Wrong network name or passphrase, or a 5 GHz-only network. Fix `firmware/secrets.toml` and run `provision` |
| `registration: failed (...)` | `HTTP status` or `server refused`: check the node password and that `iax_port` matches the server record in the portal. `transport`: no internet or DNS from the board. The node keeps retrying (5 s, doubling to 5 min) |
| `provision: error: ESP-IDF's NVS partition generator was not found` | Run `build-firmware` once; embuild installs ESP-IDF's Python tools |
| `provision: error: missing ... and no terminal to ask on` | Run `provision` in a terminal, or add the keys to `firmware/secrets.toml` |
| `command *3… refused: node … not found` | The node has no AllStarLink DNS record (not registered), or the DNS query failed (`status: dns … failed N`). With `(not in link_allowlist)`, the allowlist blocked it |
| `config: link_allowlist must be comma-separated node numbers` | Fix `link_allowlist` in `firmware/secrets.toml` and run `provision` |
| A link to a node on your own network never comes up (`leg down …: not answered in time`) | The board reaches nodes by their public address; your router must support NAT loopback (hairpinning). A static node table is planned |

## Erasing a board

```sh
espflash erase-flash
```

This removes the firmware and every setting, including the Wi-Fi passphrase
and node password. Do it before giving a board away.
