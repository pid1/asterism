<p align="center">
  <a href="LICENSE"><img alt="license: BSD 3-Clause" src="https://img.shields.io/badge/license-BSD%203--Clause-15191f"></a>
  <a href="https://github.com/pid1/asterism/actions/workflows/tests.yml"><img alt="tests" src="https://img.shields.io/github/actions/workflow/status/pid1/asterism/tests.yml?branch=main&label=tests&color=15191f"></a>
  <a href="docs/platforms/"><img alt="platform: ESP32-S3, ESP32-S2" src="https://img.shields.io/badge/platform-ESP32--S3%20%7C%20ESP32--S2-15191f"></a>
  <a href="https://www.rust-lang.org"><img alt="written in Rust" src="https://img.shields.io/badge/written%20in-Rust-15191f"></a>
</p>

<p align="center">
  <a href="docs/installation.md">Install</a> •
  <a href="docs/configuration.md">Configure</a> •
  <a href="docs/platforms/">Boards</a> •
  <a href="docs/development.md">Develop</a>
</p>

<p align="center"><em>An AllStarLink node on a cheap microcontroller board, with no Asterisk and no Linux.</em></p>

## What is Asterism?

Asterism is an open-source AllStarLink node written in Rust. It runs on an
ESP32 microcontroller instead of a Linux computer running Asterisk.

AllStarLink nodes usually run on a Raspberry Pi or a PC. Those have become
expensive. **The goal of Asterism is to run a node on the cheapest hardware
possible:** an ESP32 board that costs a fraction of a Raspberry Pi, or a
gadget you already own, such as a night light.

Asterism speaks IAX2, the protocol AllStarLink uses, so it works with other
AllStarLink nodes and with IAX clients such as Pocket Shack. This first
version has no radio attached. It works as a small conference bridge that
clients connect to and that links to other nodes. A later version will
connect a handheld radio through an audio codec and an isolated PTT.

**Status: early development.** The latest release,
[0.1.1](https://github.com/pid1/asterism/releases/tag/v0.1.1), is
experimental. Asterism is an independent project, not part of or endorsed by
AllStarLink, Inc.

## What it does

- **Runs as an AllStarLink node over Wi-Fi.** It registers with AllStarLink
  and accepts IAX2 clients, including Pocket Shack-style web logins, into a
  bridge of up to eight connections.
- **Links to other nodes** with the usual DTMF commands (`*1`, `*2`, `*3`,
  `*70`, `*76`), and accepts links from them. An optional allowlist limits
  links to nodes you name, and a startup link brings one back by itself after
  a restart or a dropped connection.
- **Announces what happened** (status, links up or down) with tones and CW,
  or with speech built from the sound files of your own ASL3 node.
- **Is set up over USB or Bluetooth**, with a web page on your local network
  for status, links and settings. An AI agent or a script can use it too.
- **Says whether the internet can reach it**, and can ask your router to open
  its port if you turn that on.
- **Reads mesh messages aloud** (E290, built with an option): one MeshCore or
  Meshtastic channel, received over LoRa, spoken to the clients on the node. It never
  transmits ([Mesh messages](docs/mesh.md)).
- **Updates itself safely:** updates are signed, and a board goes back to
  its old firmware by itself if a new one fails.
- **Uses whatever the board has:** e-ink status screens, a speaker that
  plays what the node hears, LEDs, buttons and a clock display.

The details are in the [documentation](#documentation).

## Boards

| Board | What Asterism uses on it | Status |
|---|---|---|
| [Heltec Vision Master E290](docs/platforms/heltec-e290.md) (ESP32-S3) | 2.9" e-ink status screen, button for Bluetooth setup | Reference board: most features verified on hardware |
| [Generic ESP32-S3](docs/platforms/esp32-s3-generic.md) (16 MB flash, 8 MB PSRAM) | Any board with that much memory | The [release image](https://github.com/pid1/asterism/releases/latest); verified on E290 hardware, not yet on a plain dev kit |
| [Nanit Light & Sound](docs/platforms/nanit-light-and-sound.md) (ESP32-S3) | A baby night light: speaker, lamp, clock display | Speaker, lamp, display and links verified on one unit |
| [Adafruit MagTag](docs/platforms/adafruit-magtag.md) (ESP32-S2) | E-ink screen, four NeoPixels, four buttons, speaker | Speaker, screen, pixels, buttons and links verified on one unit; no Bluetooth |

What has been tested on each board, feature by feature, is in the
[tested-hardware chart](docs/platforms/README.md#tested-hardware).

<p align="center">
  <img src="docs/images/display/e290-photo.jpg" width="600" alt="Photograph of a Heltec Vision Master E290 running Asterism. The e-ink screen shows the node number in large type, a tick and the word Registered, the board's local network address, one connected client marked T with a two-way arrow, and a QR code that opens the web UI."><br>
  <em>The E290's e-ink status screen: registered, with one client connected.</em>
</p>

## Quick start

**With an AI coding agent.** Paste this into an agent running on the
computer the board is plugged into:

```text
Flash Asterism onto the ESP32 board plugged into this computer and bring it
up as my AllStarLink node. Clone https://github.com/pid1/asterism and follow
docs/agent-install.md exactly. Do not ask me to paste passwords into this chat.
```

The agent asks you to put your Wi-Fi passphrase and node password into a
file or a hidden prompt yourself, so they never go through the chat.

**Then run it from your agent.** Once the node is up, an agent on the same
network can show who is connected, link nodes, drop links and change
settings:

```text
Help me run my AllStarLink node. It runs Asterism on this network. Clone
https://github.com/pid1/asterism and follow docs/agent-control.md exactly.
Do not ask me to paste passwords into this chat.
```

You type the node's admin password once, at a hidden prompt in your own
terminal. Links are listen-only unless you ask for two-way.

**By hand.** You need [Nix](https://nixos.org) and
[devenv](https://devenv.sh):

```sh
git clone https://github.com/pid1/asterism && cd asterism
devenv shell
esp-setup          # once: the ESP32 Rust toolchain
cp firmware/secrets.toml.example firmware/secrets.toml   # then edit it yourself
flash e290         # build, flash and write your settings (or generic, nanit, magtag)
monitor --reset    # restart the board and watch it boot (Ctrl+C quits)
```

The first build downloads and builds ESP-IDF, which takes a while. The full
steps are in [Installation](docs/installation.md).

Two things to know before you put a node online:

- **Change the web UI's admin password first.** It starts as `asterism`
  ([the web UI](docs/configuration.md#the-web-ui)).
- **Settings are stored unencrypted** on the board, so anyone holding it can
  read your Wi-Fi passphrase and node password, unless you harden the board
  with flash encryption, which can't be undone
  ([Security](docs/security.md#hardening)).

## Documentation

| Guide | What's in it |
|---|---|
| [Installation](docs/installation.md) | Flashing a board and writing your settings |
| [Install with your AI agent](docs/agent-install.md) | Step-by-step instructions written for an AI coding agent |
| [Control with your AI agent](docs/agent-control.md) | Links, status and settings from an agent or a script on your network |
| [Configuration](docs/configuration.md) | Every setting, the web UI and node links |
| [Boards](docs/platforms/) | Each supported board, and the tested-hardware chart |
| [Announcements](docs/announcements.md) | Tones and CW, or speech from your own ASL3 node's sounds |
| [Mesh messages](docs/mesh.md) | Hearing a MeshCore or Meshtastic channel read aloud on the E290 |
| [Bluetooth LE onboarding](docs/ble-onboarding.md) | Setting up a board from a phone or laptop |
| [Networking](docs/networking.md) | Port forwarding, NAT and what works without it |
| [Updates](docs/updates.md) | Signed updates, rollback and your own signing key |
| [Security](docs/security.md) | What the node exposes and what it does not protect yet |
| [Radio audio](docs/radio.md) | *Planned*: squelch, CTCSS and DTMF processing for a radio port |
| [Radio interface](docs/radio-interface.md) | *Planned*: connector pinouts, measurement checklist and hardware for connecting a radio |
| [Plugins](docs/plugins.md) | How the node is built from plugins, and each plugin |
| [Development](docs/development.md) | The dev environment, every command and the toolchains |
| [Conformance](docs/conformance.md) | How Asterism is tested against a real ASL3 node |

## Design principles

- **Fails closed.** With no authentication plugin built in, the node
  accepts no inbound connections.
- **A small core.** The core does no I/O and knows no platform, so it builds
  and is tested on a laptop. Everything else is a plugin chosen at build
  time.
- **Off until you turn it on.** Default builds have the minimum; extras are
  opt-in.
- **Checked against the real thing.** A real ASL3 node is the reference the
  tests compare against.

## Contributing

Pull requests are welcome. Run `check` and `tests` before submitting, as
described in [Development](docs/development.md). If you are an AI agent
working in this repository, read **[AGENTS.md](AGENTS.md)** first.

## License

BSD 3-Clause. See [LICENSE](LICENSE).
