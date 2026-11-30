<p align="center">
  <a href="LICENSE"><img alt="license: BSD 3-Clause" src="https://img.shields.io/badge/license-BSD%203--Clause-15191f"></a>
  <a href="https://github.com/pid1/asterism/actions/workflows/tests.yml"><img alt="tests" src="https://img.shields.io/github/actions/workflow/status/pid1/asterism/tests.yml?branch=main&label=tests&color=15191f"></a>
  <a href="docs/platforms/"><img alt="platform: ESP32-S3" src="https://img.shields.io/badge/platform-ESP32--S3-15191f"></a>
  <a href="https://www.rust-lang.org"><img alt="written in Rust" src="https://img.shields.io/badge/written%20in-Rust-15191f"></a>
</p>

<p align="center">
  <a href="docs/installation.md">Install</a> •
  <a href="docs/configuration.md">Configure</a> •
  <a href="docs/platforms/">Platforms</a> •
  <a href="docs/development.md">Develop</a>
</p>

<p align="center"><em>An AllStarLink-compatible node on a small board, with no Asterisk and no Linux.</em></p>

## What is Asterism?

Asterism is an open-source, AllStarLink-compatible node for embedded
platforms, written in Rust. It speaks IAX2 to other nodes and to IAX clients
such as Pocket Shack, and runs on a microcontroller instead of a Linux box
running Asterisk. The first platforms are the ESP32-S3 and the Heltec Vision
Master E290.

The first version has no radio: it is a small conference bridge that clients
connect to and that links out to other nodes. A later version puts a Baofeng
on it through an audio codec and an isolated PTT.

**Status: early development.** On the E290 the firmware joins Wi-Fi,
registers with AllStarLink over HTTPS, accepts IAX2 client calls into its
bridge, finds other nodes in AllStarLink DNS and links to them on a DTMF
command; a link to an ASL3 node has been verified on hardware. Everything
below marked *planned* does not exist yet.

Asterism is an independent project. It is not part of, or endorsed by,
AllStarLink, Inc.

## What it does

Today:

- **Builds for the ESP32-S3** with Rust std on ESP-IDF, one thin firmware
  binary per board.
- **Boots on the Heltec Vision Master E290** and reports chip, flash, PSRAM and
  heap over USB.
- **Builds a generic ESP32-S3 image** for any board with 16 MB of flash and
  8 MB of octal PSRAM, the image releases ship. It builds in CI; hardware
  verification is pending.
- **Runs as an AllStarLink node** on Wi-Fi: registers over HTTPS (certificate
  checked against ESP-IDF's CA bundle) and accepts IAX2 clients, with call
  tokens and MD5, into a bridge of up to eight legs.
- **Accepts web-transceiver style logins** (Pocket Shack and similar), checked
  with AllStarLink's token service.
- **Links to AllStarLink nodes** with app_rpt's DTMF commands (`*1`, `*2`,
  `*3`, `*70`, `*76`), finding them in AllStarLink DNS, and accepts links
  from nodes whose DNS record matches the address they call from. An
  optional allowlist limits links to nodes you name.
- **Keeps credentials out of the firmware.** Wi-Fi and the node password are
  written to the board's flash at install time; the image is the same for
  everyone. (That storage is not encrypted yet.)

Planned:

- **Speech** for status and link announcements, and a static node table on
  the board.
- **Encrypted settings storage**, flash encryption and Secure Boot for
  release builds.
- **Onboards from your phone** over Bluetooth, with a LAN-only web page for
  later changes.
- **Updates itself** with signed A/B firmware images, only when you ask.

## Quick start

### Install with your AI agent

Paste this into any AI coding agent running on the computer the board is
plugged into:

```text
Flash Asterism onto the ESP32-S3 board plugged into this computer and bring it
up as my AllStarLink node. Clone https://github.com/pid1/asterism and follow
docs/agent-install.md exactly. Do not ask me to paste passwords into this chat.
```

The agent will ask you to put your Wi-Fi passphrase and node password into a
file or a hidden prompt yourself; they never go through the chat.

### Or do it by hand

No release has been published yet. Release images (the generic ESP32-S3
build) are flashed and provisioned with Python alone, no Rust toolchain: see
[Installation](docs/installation.md#install-a-release-image). To build from
source, with [Nix](https://nixos.org) and [devenv](https://devenv.sh)
installed:

```sh
git clone https://github.com/pid1/asterism && cd asterism
devenv shell
esp-setup          # once: the Xtensa Rust toolchain
cp firmware/secrets.toml.example firmware/secrets.toml   # then edit it yourself
flash e290         # build, flash, and write your settings (or: flash generic)
monitor            # restart the board and watch it boot (Ctrl+C quits)
```

The first firmware build downloads and builds ESP-IDF, which takes a while.
See [Installation](docs/installation.md) for the full steps and
[Development](docs/development.md) for every command.

## Design principles

- **Fails closed.** With no authentication plugin built in, the node accepts
  no inbound connections.
- **A small core.** The core is sans-IO and platform-agnostic, so it builds and
  is tested on a laptop. Everything else is a plugin chosen at build time.
- **Off until you turn it on.** Default builds have the minimum; extras are
  opt-in features.
- **Proven against the real thing.** Every change is checked against a real
  ASL3 reference node, not just our own tests. *(planned)*
- **One public port.** UDP 4569 for IAX2 and nothing else on the internet.
  *(planned)*

## Documentation

| Guide | What's in it |
|---|---|
| [Installation](docs/installation.md) | Flashing and provisioning a development build |
| [Install with your AI agent](docs/agent-install.md) | Step-by-step instructions written for an AI coding agent |
| [Configuration](docs/configuration.md) | Settings, provisioning, and the current security level |
| [Platforms](docs/platforms/) | Supported boards and what has been verified on each |
| [Development](docs/development.md) | The dev environment, commands, toolchains and pinned versions |

## Contributing

Pull requests are welcome. Run `check` and `tests` before submitting, as
described in [docs/development.md](docs/development.md). If you are an AI agent
working in this repository, read **[AGENTS.md](AGENTS.md)** first.

## License

BSD 3-Clause. See [LICENSE](LICENSE).
