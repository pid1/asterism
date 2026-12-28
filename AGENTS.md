# AI Agent Instructions

This document provides guidance for AI coding assistants (Claude, Cursor, Copilot, etc.) working on this codebase.

It is the home for agent guidance specifically. Documentation written for people
lives in [docs/](docs/) and is linked from the README: [installation](docs/installation.md),
[configuration](docs/configuration.md), [platforms](docs/platforms/) and
[development](docs/development.md). When a change alters how Asterism is
installed, configured or developed, update the relevant page there as well as this one.

## About Asterism

Asterism is an AllStarLink-compatible IAX2 node for embedded platforms, in Rust,
with no Asterisk and no Linux. A sans-IO, `no_std + alloc` core
(`crates/asterism-core`) is linked into one thin firmware binary per board
(`firmware/asterism-<board>`). Everything beyond what a radioless node strictly
needs is a compile-time plugin. A Python conformance harness (`conformance/`)
checks behavior against a real ASL3 reference peer (`reference/asl3`).

### Layout

| Path | What it is |
|---|---|
| `Cargo.toml` | Host workspace: `crates/*`, built with the pinned stable toolchain |
| `crates/asterism-core` | Platform-agnostic core: IAX2, call tokens, μ-law, traits (`codec::Codec` for codec plugins) |
| `crates/asterism-platform-host` | `asterism-host`: the node on a computer, for tests and CI, with a control interface, pcap, and a simulated radio and clock |
| `crates/asterism-plugin-auth-iaxclient`, `-auth-asl-public`, `-auth-asl-node` | The auth plugins: named IAX2 clients, AllStarLink app logins, inbound node links |
| `crates/asterism-plugin-lookup-asl-dns`, `crates/asterism-plugin-reg-asl-http` | AllStarLink node lookup (DNS) and registration (HTTPS), without I/O |
| `crates/asterism-plugin-announce` | Announcements: tones, CW and phrase-bank speech |
| `crates/asterism-plugin-display-status` | The status screen's layout and the e-ink refresh policy |
| `crates/asterism-ble-onboard` | Bluetooth onboarding's profile, validation and state machine (host-tested) |
| `crates/asterism-plugin-codec-adpcm` | ADPCM codec plugin (IAX2 format 0x20, bit-exact with ASL3), offered after μ-law; in `asterism-host` and every board behind the `codec-adpcm` feature (on by default) |
| `crates/asterism-plugin-codec-gsm` | GSM 06.10 full-rate codec plugin (IAX2 format 0x2), a port of libgsm (its notice kept), bit-exact with libgsm and ASL3, offered after μ-law and ADPCM; in `asterism-host` and every board behind the `codec-gsm` feature (on by default; the test-only `codec-bench` feature times it) |
| `crates/asterism-dsp-cos` | Software COS for a radio port: energy detector with a hiss check, pre-roll, kerchunk filter (integer, no_std, host-tested); not in firmware yet ([Radio](docs/radio.md)) |
| `crates/asterism-dsp-ctcss` | CTCSS tone encoder and decoder for a radio port (integer, no_std, host-tested); not in firmware yet |
| `crates/asterism-dsp-dtmf` | DTMF decoder for receive audio and link muting (fixed-point Goertzel, no_std, host-tested); not in firmware yet |
| `crates/asterism-radio` | A radio port on the bridge: drives an `AudioPort` (the trait is `asterism_core::radio`) through the COS and DTMF crates into a local leg, and transmits with PTT, hang time, the timeout timer, station ID and the callsign gate (no transmitting without a callsign; RF commands off by default). no_std, host-tested with the simulated port of `asterism-platform-host` (`[radio]`, `--sim-clock`; TOT-01, ID-01, DTM-01); not in firmware yet ([Radio](docs/radio.md)) |
| `crates/asterism-plugin-id-cw` | Station ID in CW: the callsign at 20 WPM, 800 Hz, −20 dBFS, streamed without allocation (Morse table and sine from `asterism-plugin-announce`); not in firmware yet |
| `crates/asterism-plugin-statpost` | Status reports to the AllStarLink stats service (ASL3's statpost) without I/O: the report built as app_rpt builds it (checked byte for byte against a captured ASL3), its schedule and totals; off unless the owner sets `statpost`; in `asterism-host` only to a loopback receiver (`[statpost]`, STP-01 to STP-03) and on every board on a `statpost` thread, only while registered. Never post to the real stats service in a test |
| `crates/asterism-plugin-mesh-meshcore` | MeshCore channel messages, receive only: packet parsing, MAC, AES; it cannot make a packet ([Mesh](docs/mesh.md)) |
| `crates/asterism-plugin-mesh-meshtastic` | Meshtastic channel messages, receive only. Meshtastic's firmware and protobufs are GPL-3.0: work from its documentation, never read or copy that code |
| `crates/asterism-mesh-text` | What both meshes share: the message, key parsing, and which messages are read out and as what words (repeats, age, rate, length, daily characters) |
| `crates/asterism-plugin-tts-elevenlabs` | ElevenLabs speech without I/O: request, reply clean-up, errors without the text or the key |
| `crates/asterism-sx1262-rx` | SX1262 LoRa receiver driver with no transmit command (a test checks every command it sends). Never add one |
| `crates/asterism-lan-peers` | When the boards ask again for a LAN caller's hardware address, so a reply doesn't wait for ARP (issue #62); no I/O |
| `crates/asterism-portmap` | Router port mapping without I/O: PCP, NAT-PMP, UPnP IGD; one expiring mapping of the node's IAX2 UDP port; on the boards (not the MagTag's default build) behind the `port_mapping` setting (off by default); tested against simulated routers and one real UPnP router |
| `crates/asterism-txqueue` | Lock-free single-producer single-consumer datagram ring: the ESP32 node thread queues what the core sends and the `udp-send` thread sends it (host-tested) |
| `crates/asterism-device-config` | Device access settings (inbound node lists, client accounts) as stored in NVS: decoding and validation, host-tested |
| `firmware/` | Separate Cargo workspace for ESP32 boards (Xtensa `esp` toolchain, ESP-IDF via embuild) |
| `firmware/asterism-platform-esp32` | What every board shares: threads, Wi-Fi, NVS settings, HTTPS, DNS, port mapping, the mesh listener |
| `firmware/asterism-e290` | Heltec Vision Master E290 firmware |
| `firmware/asterism-esp32s3-generic` | Generic ESP32-S3 firmware (16 MB flash, 8 MB octal PSRAM): the release build |
| `firmware/asterism-nanit` | Nanit Light & Sound night light firmware: speaker, clock display, lamp |
| `firmware/asterism-magtag` | Adafruit MagTag firmware (ESP32-S2, 4 MB flash): speaker, e-ink status, NeoPixels, four buttons |
| `firmware/asterism-plugin-display-e290` | E290 e-ink panel driver and display thread (`display` feature, off by default) |
| `crates/asterism-plugin-webui` | LAN web UI without the HTTP server: LAN-only check, sessions, CSRF, admin password hashing, settings schema, pages (host-tested) |
| `firmware/asterism-plugin-webui-esp32` | The web UI on `esp_http_server`, settings in NVS as `provision` stores them (`webui` setting, on by default) |
| `crates/asterism-maintenance` | The maintenance lock: one firmware update, Bluetooth onboarding window or settings save at a time; updates and windows need an idle node and make it refuse new calls and links (host-tested) |
| `crates/asterism-plugin-ota` | Updates without I/O: signed manifest, Ed25519, versions, update session, self-test, schedule |
| `crates/asterism-ota-tool` | Host tool: update keys, signing, `verify` (a board's exact checks on a file, and for `-hardened-sb` boards the Secure Boot signature ESP-IDF checks) |
| `firmware/asterism-plugin-ota-esp32` | Updates on the board: slot writes, self-test and rollback, fetcher, the web UI's API |
| `firmware/keys` | Update public keys; `ota-dev-DO-NOT-USE.pem` is the public development key, the only private key allowed in the repo |
| `firmware/asterism-plugin-ble-onboard` | Bluetooth LE onboarding on NimBLE (E290, generic and Nanit); profile, validation and state machine in `crates/asterism-ble-onboard` ([docs/ble-onboarding.md](docs/ble-onboarding.md)) |
| `docs/setup/index.html` | The Web Bluetooth setup page (one static file, no dependencies) |
| `conformance/` | pytest harness and packet captures |
| `reference/asl3` | The ASL3 reference peer (QEMU VM) |
| `fuzz/` | cargo-fuzz targets (own workspace, nightly) |
| `docs/` | Documentation for people |

## Development Environment

This project uses [devenv](https://devenv.sh) (Nix) for a reproducible
environment. No Docker.

```bash
devenv shell
esp-setup        # once: Xtensa Rust toolchain via espup
check            # before finishing any change
tests
```

All commands run inside `devenv shell` (or as `devenv shell -- <command>`).

| Command | Description |
|---------|-------------|
| `check` | `cargo fmt --check` + `cargo clippy -D warnings` (host), `cargo fmt --check` (firmware, fuzz), one version for both workspaces (`firmware/tools/version.py`) |
| `check-firmware` | `cargo clippy -D warnings` for `firmware/`, with and without the E290's `display` and `mesh` features, with its `codec-bench` feature, the generic build with `no-auth`, and the MagTag for the ESP32-S2 |
| `tests` | `cargo test --workspace` (host). `devenv test` runs `check` and `tests` |
| `conformance` | pytest in `conformance/` |
| `visqol-setup` | Install the speech scorer for AUD-01 into `target/visqol-venv` (`conformance-suite audio` does it when needed) |
| `conformance-suite` | Every DUT scenario (but BR-03, a ten-minute load test) against a fresh `asterism-host`, the running ASL3 VM (`reference/asl3/up`), the local registration mock, a local statpost receiver and a simulated radio port; unexpected skips fail. CI's `links` job (`.github/workflows/links.yml`, also run weekly against the latest ASL3) |
| `fuzz [target\|all] [seconds] [libFuzzer options]` | A cargo-fuzz target (`parse_frame` by default, `parse_ies`, `dns_wire`, `portmap_wire`, `mesh_wire`, or `all`) for 60 s by default, on the nightly pinned in `fuzz/rust-toolchain.toml`, from the committed seeds plus the local corpus; a crash fails and leaves the input in `fuzz/artifacts/`. CI's `fuzz` jobs |
| `deny [checks]` | `cargo deny` (advisories, licenses, sources by default) on all three workspaces with the one `deny.toml`. CI's `deny` job |
| `esp-setup` | Install the Xtensa Rust toolchain (once) |
| `build-firmware [board] [cargo options]` | Build a board's firmware, `e290` (default), `generic`, `nanit` or `magtag` (cargo options such as `--features display` are passed on), plus a merged image; fails if an image contains a value from `firmware/secrets.toml`, or if the check's self-test (planted dummy values) is not caught; prints the static internal RAM (`firmware/tools/ram_report.py`) |
| `flash [board] [--no-provision] [cargo options]` | Build, flash and provision NVS from `firmware/secrets.toml` (default `e290`; e.g. `flash e290 --features display`); set `ESPFLASH_PORT` to pick the port. `flash magtag` uses esptool (see docs/platforms/adafruit-magtag.md) |
| `provision` | Write Wi-Fi and node settings to the board's NVS partition, no rebuild |
| `build-phrases --from-asl <dir> [--out FILE] [--listen WAV]` | Builds a phrase bank on this machine from a copy of an ASL3 node's `sounds/en` (default output `target/phrases-asl.bin`); never commit the sounds or the bank |
| `flash-phrases <bank> [--port P] [--dry-run]` | Checks an announcement phrase bank (magic, version, CRC-32, size) and writes it into the board's `phrases` partition (0x620000, 256 KiB) with espflash (or esptool), touching nothing else; `--erase` erases the partition (tones and CW again); `--where` prints offset and size |
| `harden` | Opt-in flash encryption + encrypted NVS, and with `--secure-boot` Secure Boot v2: `plan` (default), `keys`, `build`, `simulate` (virtual eFuses; `--upgrade` for the upgrade), `apply` and `upgrade` (development mode to release mode with Secure Boot), dry runs unless `--execute` (agents never pass `--execute`). Test keys go under `target/` (`ASTERISM_HARDENING_DIR`) |
| `nodectl <command>` | Controls a running node over the network through its web UI (status, links, settings, restart); plain Python. Agents helping a person run a node follow [docs/agent-control.md](docs/agent-control.md). Rule 3 applies to testing it |
| `monitor` | Shows the board's serial output WITHOUT restarting it; `--reset` restarts it through `espflash reset` first (boot log); blocks until Ctrl+C (`--seconds N`, `--log FILE`, `--port P`). Holds the port lock: `flash`, `provision` and `flash-phrases` refuse while it runs |

### Firmware and the core

The board runs the same core and plugins as `asterism-host`: auth chain
`asl-public` + `asl-node` + `iaxclient` when client accounts are
provisioned, with the inbound node lists and accounts read and checked by
`crates/asterism-device-config` (host-tested); node lookup
by AllStarLink DNS (TXT over UDP on an `asl-dns` thread, codec in
`asterism-plugin-lookup-asl-dns::wire`); DTMF link commands from legs with
`may_command`, and the same commands from the web UI's admin (`control.rs`). Device settings are provisioning keys (`[[client]]` tables,
`inbound_allow`, `inbound_deny`, `link_allowlist`, `startup_link`,
`startup_link_mode`, `nodes`, `dns_domain`,
`allow_same_nat`, `announce`, `announce_mode`; see docs/configuration.md).
Announcements (`asterism-plugin-announce`, cargo feature `announce`, on in
`asterism-host` and every board) are tones and CW unless the user builds a
phrase bank from their own ASL3 node's sound files with `build-phrases`
and flashes it (docs/announcements.md). The project ships no voice audio:
never commit an AllStar sound file or a phrase bank built from them
(a conformance selftest fails on audio files in the tree). For testing,
copy the reference VM's sounds into `target/`. To link the ASL3 VM with the
board, follow "Manual check" in docs/platforms/heltec-e290.md: for that test
the board runs as the VM's private node 1997, unregistered. The
`monitor` command attaches without restarting the board (status lines come
every 60 s); start one long `monitor --seconds N --log FILE` in the
background and run tests while it records, but stop it before `flash` or
`provision`: they refuse to run while it holds the port (see rule 10).
Restart the board only through espflash (`monitor --reset`, `espflash
reset`, or the reset after `flash` and `provision`), never by toggling
DTR/RTS yourself. Never pass a
value from `firmware/secrets.toml` on a command line (process listings show
it): read it inside a script.

## For AI Agents

**CRITICAL**: When working in this repository, follow these rules:

### 1. Core Fails Closed

With no auth plugin compiled in, the node accepts no inbound connections.

❌ **Don't:**
- weaken, bypass or replace the `DenyAll` default `Auth` implementation;
- add an "allow all" path for testing that can be built into firmware;
- accept a NEW without a call token.

✅ **Do:** keep scenario AUTH-00 (no auth plugin rejects every inbound NEW)
passing, and add a test for every new way a connection can be accepted.

### 2. Never Log or Commit Secrets

❌ **Don't:**
- log, print or commit keys, API keys, node passwords or Wi-Fi passphrases,
  including in panics, `cargo:warning` lines and test output;
- commit `firmware/secrets.toml` or any other `*.local.*` file;
- read or print the values in `firmware/secrets.toml` (key names are fine);
- compile credentials into firmware: they go in NVS through `provision`;
- use a real node number, callsign, location or SSID in docs, tests or examples.

✅ **Do:** use example node number `123456`, `example-network` for SSIDs, and
obviously fake keys. Only `firmware/tools/provision.py` reads credentials, and
it never echoes them.

### 3. Never Key Up on Anyone Else's Node

❌ **Don't:** connect to, link to or key up any node other than Jonathan's own
in a live or hardware test, or point the conformance harness at a public node.

✅ **Do:** use the ASL3 reference peer in `reference/asl3` and the scripted peer
for everything else. For a hardware link test to Jonathan's own node, set
`link_allowlist` in `firmware/secrets.toml` to that node first (the board
then refuses links to or from any other node), check its link list (`text
… "L …"`) is empty before sending audio, and keep statpost off.

### 4. asterism-core Stays Platform-Agnostic

❌ **Don't:** add ESP-IDF, sockets, clocks, threads, `std` or any platform crate
to `asterism-core`.

✅ **Do:** keep the core sans-IO (datagrams and timestamps in, datagrams and
events out). Platform code goes in `asterism-platform-*`, board code in
`firmware/` or `asterism-board-*`.

### Updates and eFuses

❌ **Don't:** burn an eFuse, or run `espefuse` or `espsecure` against a
real board; enable Secure Boot, flash encryption or anti-rollback in
`firmware/sdkconfig.defaults` (published images burn no fuses); commit a
private key other than `firmware/keys/ota-dev-DO-NOT-USE.pem`; make a
release build embed the development key.

✅ **Do:** keep update decisions in `crates/asterism-plugin-ota` with a
test for each new way an update can be accepted; never write flash while a
call is up (updates hold the maintenance lock, `asterism-maintenance`, which
keeps new calls and links out while they run).

### 5. Run Everything CI Runs

Before you finish, run:

```bash
check
tests
conformance
build-firmware e290     # when you touched firmware/ or anything it links
build-firmware generic  # likewise
check-firmware          # likewise
```

CI (`.github/workflows/tests.yml`) runs the same devenv scripts, `deny`
included, and `.github/workflows/fuzz.yml` runs `fuzz` for each target
(run `fuzz all 60` when you touched a parser); `weekly.yml` reruns the
links job against the latest ASL3, `deny` for new advisories, and the
long fuzz pass. Releases
(`.github/workflows/release.yml`, on a `v*` tag) ship only the generic
build, as a draft for the maintainer to publish; never push a tag or
publish a release yourself. A firmware
change that was not flashed and watched on a real board must say so in the PR.

### 6. Keep Docs in Sync

Docs claim only what exists today; anything else is marked *planned*. A new
command goes in `devenv.nix`, the table above and
[docs/development.md](docs/development.md). A new board gets a page under
[docs/platforms/](docs/platforms/), listing what was verified on hardware. A
pinned version change goes in the versions table in docs/development.md.

### 7. Pin Versions

ESP crate versions (`esp-idf-svc`, `esp-idf-hal`, `esp-idf-sys`, `embuild`) are
pinned with `=` in `firmware/Cargo.toml` and move together; do not bump them
just to clear a `cargo deny` advisory: report it and add a dated, justified
`ignore` in `deny.toml` instead. GitHub Actions are
pinned by full commit SHA with the version in a comment; look the SHA up, never
guess it.

### 8. Pull Request Format

Open PRs with `gh pr create` and follow the template at
`.github/pull_request_template.md`. **`gh pr create` does not auto-apply the
template**, so fill the sections in yourself and pass them with `--body-file`.
State honestly what was tested, and whether it ran on real hardware.

### 9. Power Saving Is Off

The owner's rule (2026-12-01): a node is mains-powered infrastructure, so
**no power saving of any kind** runs on any board: no Wi-Fi modem sleep, no
power management, light sleep or tickless idle, no dynamic frequency
scaling, nothing that powers down the radio or baseband. Boards run at full
capacity (2026-12-18): the CPU at the chip's maximum clock (240 MHz on the
ESP32-S3 and S2), and the code on the audio path built for speed. Power
saving, if it ever comes, is its own task started by the owner.

❌ **Don't:** enable `CONFIG_PM_ENABLE`, tickless idle, Wi-Fi power save
(`esp_wifi_set_ps` with anything but `WIFI_PS_NONE`) or any sleep option,
run the CPU below its maximum, or leave such a setting to an ESP-IDF default.
Don't trade speed for size unless the board's flash or RAM cannot fit the
faster build (the MagTag's ESP-IDF C code stays at `-Os` for that reason).

✅ **Do:** pin every such option in `firmware/sdkconfig.defaults` (or the
board's own overlay) and check the effective `sdkconfig`; turn Wi-Fi power
save off at run time and keep it visible (the status line says `Wi-Fi power
save off`, and anything else is logged as a warning). Every new board port
must do the same (docs/platforms/README.md).

The one deliberate exception, the maintainer's decision of 2026-11-30: the
e-ink controller's own deep sleep between display updates
(`firmware/asterism-plugin-display-e290/src/ssd1680.rs`). It protects the
panel and cannot delay packets or audio. Do not change it.

### 10. Restart Boards Only Through espflash

Restarting an ESP32-S3 by toggling DTR/RTS on its USB Serial/JTAG port (what
`monitor` used to do when it opened the port) left the board's USB console
dead several times on macOS until the board was unplugged (#62). Use
`monitor` (attaches without a reset), `monitor --reset` or `espflash reset`,
keep resets few, and leave at least 10 s between two of them: the same hang
has followed two espflash resets about 2 s apart. If the USB console stops
answering, stop and ask for the board to be replugged rather than retrying.

One tool on the port at a time. On macOS `monitor` and espflash can open the
port together, and espflash then stalls (once for over an hour) because the
monitor reads its replies. `monitor` holds an advisory lock on the port
(`firmware/tools/portlock.py`), and `flash` and `provision` refuse to start,
naming the holder, while it or any other process has the port open. Stop the
monitor first; do not work around the refusal. Put a timeout on every board
command and treat a timeout as a failure to report.

## Sadr

### Build and test
- On a Linux host with Nix 2.36.0 and devenv 2.4.0, these run green: `devenv shell -- check`, `tests`, `conformance`, `esp-setup`, `build-firmware e290`, `build-firmware generic`, `check-firmware`, `deny` and `fuzz all 30`. Then `reference/asl3/up` and `conformance-suite` against the local ASL3 VM, which needs /dev/kvm readable by the user. Flashing and hardware tests need a board.

### Toolchain
- Cargo has no cooldown setting. Date Cargo.lock, firmware/Cargo.lock and fuzz/Cargo.lock with lockage.py, and pin young entries back with `cargo update -p NAME@VERSION --precise OLDER`. When a workflow pins the nixpkgs revision that installs devenv, keep it at the revision that devenv.lock locks, and move the two together.
- firmware/tools/requirements-ble.txt and requirements-provision.txt lock every pip package with hashes. The direct packages are in the `.in` file beside each. "Pinned versions" in docs/development.md has the `uv pip compile` command, with the 7-day cooldown.

### Holds
- Hold: ESP-IDF at v5.5 patch releases (newest v6.1.1). v6 switches the C library to picolibc, so the move is a deliberate change with hardware tests, not an upkeep bump (docs/development.md, "Pinned versions"). Win's call, 2026-12-28. Added 2026-12-28T12:00Z, revisit 2027-03-28T12:00Z.
