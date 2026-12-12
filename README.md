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
  `*3`, `*70`, `*76`), finding them in a small static node table or
  AllStarLink DNS, and accepts links from nodes whose address matches the
  one they call from (with a rule for nodes behind your own router). An
  optional allowlist limits links to nodes you name.
- **Announces what it did**: `*70` status and links coming up, going down
  or failing, only to the client that asked or the clients on the node by
  default, and never over anyone talking. See [Announcements](#announcements)
  for what you hear.
- **Keeps credentials out of the firmware.** Wi-Fi and the node password are
  written to the board's flash at install time; the image is the same for
  everyone. (That storage is not encrypted yet.)
- **A web UI on your local network**: an open status page, and settings,
  config export and import and the admin password behind a login. It
  answers only private and link-local addresses. **Its admin password
  starts as `asterism`: change it first** (every page warns until you do).
  Plain HTTP on your LAN; HTTPS is not offered. See
  [the web UI](docs/configuration.md#the-web-ui).
- **Signed updates with rollback.** The board writes an update into its
  second app slot, checks it is signed with the key it was built with, and
  goes back to the old firmware by itself if the new one fails a self-test
  after boot. Started from the web UI's firmware page (upload, with an
  admin-only override for unsigned images) or with the one-shot `ota_url`
  setting written over USB. An update runs only while no call or link is
  up and refuses new ones until it ends. See [Updates](docs/updates.md).

- **Onboarding over Bluetooth LE** from a phone or laptop: the reference
  Python client writes Wi-Fi, node settings and the web UI admin password,
  checked by the board with the same rules as USB provisioning. Bluetooth
  runs only during a short onboarding window (a new board, or a long press
  on an idle node's button) and new calls wait until it closes; the E290
  with its screen pairs by passkey (about 25 seconds to type it). Verified
  on the E290 with its screen. See
  [Bluetooth LE onboarding](docs/ble-onboarding.md).

Built but not yet verified on hardware:

- **Automatic updates** (a daily check of the project's releases, off by
  default), **fetching the latest release** from the firmware page, and
  **release-signed images**: the release signing key and the release
  workflow have not run yet.
- **The Bluetooth setup page** (Web Bluetooth, so Chrome and Edge; not
  Safari on iPhone) and **Bluetooth onboarding on boards without a
  display** (Just Works pairing, admitted by a button press).

- **An e-ink status screen** on the E290 (callsign, node number,
  registration, address, links and who was last heard), off by default
  behind the firmware's `display` feature until it has run on a board. See
  [What it looks like](#what-it-looks-like).

Planned:

- **Encrypted settings storage**, flash encryption and Secure Boot for
  release builds.
- **A native onboarding app** for iPhone (Bluetooth onboarding works
  from Chrome or Edge and `ble_onboard.py` today).

## Announcements

Asterism ships no voice audio. By default announcements are **tones and
CW**. For spoken announcements you build a phrase bank yourself and write it
to your board with `flash-phrases`:

- **Option A:** the AllStarLink sound files from your own ASL3 node,
  packed on your machine with `build-phrases --from-asl …`.
- **Option B:** your own clips from ElevenLabs, made with your own account
  and API key with `crates/asterism-plugin-announce/tools/generate_clips.py`.

The bank is for your own node: never commit it or redistribute it with
Asterism. How-to: [docs/announcements.md](docs/announcements.md).

## What it looks like

The E290's 2.9" e-ink status screen, 296 × 128 pixels.

<p align="center">
  <img src="docs/images/display/e290-photo.jpg" width="700" alt="Photograph of a Heltec Vision Master E290 running Asterism. The e-ink screen shows the node number in large type, a tick and the word Registered, the board's local network address, and one connected client marked T with a two-way arrow."><br>
  <em>Photograph: the maintainer's own node, registered, with one test client connected.</em>
</p>

The images below are **host renders**: drawn on a laptop by the same code
that drives the panel, shown at three times its size, with example data.

<p align="center">
  <img src="docs/images/display/three-legs@3x.png" width="444" alt="Host render of the status screen: callsign N0CALL and node number 123456 in large type; a tick and the word Registered with the address 192.0.2.10; three links, R 1998, T 1999 and T N0CALL-P, each with a mode symbol; and Last heard N0CALL-P."><br>
  <em>Host render: registered, a monitor link, a transceive link and a client; the client was last heard.</em>
</p>

<p align="center">
  <img src="docs/images/display/overflow@3x.png" width="444" alt="Host render of the status screen with eight legs: five links in two columns and the line +3 more, then Last heard N0CALL-P."><br>
  <em>Host render: eight legs; the ones that do not fit are counted.</em>
</p>

<p align="center">
  <img src="docs/images/display/no-wifi@3x.png" width="444" alt="Host render of the status screen without Wi-Fi: callsign and node number, a warning sign with the words No Wi-Fi, and Reconnecting."><br>
  <em>Host render: Wi-Fi lost.</em>
</p>

Every screen is in [docs/images/display](docs/images/display/); the
[E290 page](docs/platforms/heltec-e290.md#e-ink-status-screen) describes the
layout and when the panel refreshes.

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
monitor --reset    # restart the board and watch it boot (Ctrl+C quits)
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
| [Announcements](docs/announcements.md) | Tones and CW by default; spoken announcements from your own ASL3 node's sounds or your own ElevenLabs clips |
| [Bluetooth LE onboarding](docs/ble-onboarding.md) | The GATT profile, pairing, the setup page and the reference client |
| [Networking](docs/networking.md) | Port forwarding, NAT and what works without it |
| [Security](docs/security.md) | What the node exposes and what it does not protect yet |
| [Updates](docs/updates.md) | Signed updates, rollback, your own signing key, automatic updates |
| [Platforms](docs/platforms/) | Supported boards and what has been verified on each, with the [tested-hardware chart](docs/platforms/README.md#tested-hardware) |
| [Development](docs/development.md) | The dev environment, commands, toolchains and pinned versions |

## Contributing

Pull requests are welcome. Run `check` and `tests` before submitting, as
described in [docs/development.md](docs/development.md). If you are an AI agent
working in this repository, read **[AGENTS.md](AGENTS.md)** first.

## License

BSD 3-Clause. See [LICENSE](LICENSE).
