# Development

Asterism is two Cargo workspaces and a Python harness, all run from one
[devenv](https://devenv.sh) shell:

- the **host workspace** at the repo root (`crates/*`): the core and anything
  else that builds on a laptop, on the pinned stable Rust;
- the **firmware workspace** in `firmware/`: one binary per board, built with
  the Xtensa Rust toolchain and ESP-IDF;
- the **conformance harness** in `conformance/` (Python 3.15, pytest).

No Docker.

## Setup

You need [Nix](https://nixos.org/download) and devenv. Then:

```sh
git clone https://github.com/pid1/asterism && cd asterism
devenv shell
esp-setup          # once per machine, for firmware work
```

The first `devenv shell` installs the pinned stable Rust through rustup.
`esp-setup` runs espup, which installs the Xtensa Rust toolchain.

### Where things are installed

| What | Where | Installed by |
|---|---|---|
| Host Rust (stable, clippy, rustfmt) | `~/.rustup/toolchains/1.100.1-*` | rustup, on first use |
| Nightly Rust for fuzzing | `~/.rustup/toolchains/nightly-2026-12-06-*` | rustup, on the first `fuzz` |
| Xtensa Rust (`esp` toolchain) and its clang | `~/.rustup/toolchains/esp`, symlink `~/.espup/esp-clang` | `esp-setup` (espup) |
| espup's environment file (`LIBCLANG_PATH`) | `.devenv/export-esp.sh`, loaded by the shell | `esp-setup` |
| ESP-IDF, its GCC, CMake, Ninja and Python env | `firmware/.embuild/` (gitignored, about 4.5 GB) | embuild, on the first firmware build |
| Everything else (espflash, esptool, ldproxy, cargo-fuzz, cargo-deny, Python, uv, QEMU, mkisofs, tcpdump, tshark, ffmpeg) | Nix store | devenv |

The shell unsets `IDF_PATH`, so an ESP-IDF installed elsewhere (for example an
old `~/esp/esp-idf` or `~/.espressif`) is never used. To start the firmware
toolchain from scratch, delete `firmware/.embuild` and `firmware/target`.

## Commands

| Command | What it does |
|---|---|
| `check` | `cargo fmt --check` and `cargo clippy --all-targets -D warnings` on the host workspace, `cargo fmt --check` on firmware and fuzz, and `firmware/tools/version.py` (one version for both workspaces; see [Versions and releases](#versions-and-releases)) |
| `check-firmware` | `cargo clippy -D warnings` on the firmware workspace (all but the MagTag), then on `asterism-e290` with `--features display`, with `--features display,mesh` and with `--features codec-bench` (test only: times the GSM codec at boot), then on `asterism-esp32s3-generic` with `--features no-auth` (no auth plugin: the core's `DenyAll` is the only policy, for AUTH-00 on hardware), then on `asterism-magtag` for `xtensa-esp32s2-espidf` |
| `tests` | `cargo test --workspace` (host); extra arguments are passed on. Not `test`, which is a shell builtin. `devenv test` runs `check` then `tests` |
| `conformance` | `python -m pytest` in `conformance/`; extra arguments are passed on |
| `visqol-setup` | Installs the speech scorer AUD-01 uses into `target/visqol-venv` (once; `conformance-suite` does it when needed). See [Conformance](conformance.md#aud-01-audio-quality) |
| `conformance-suite [links\|registration\|statpost\|md5\|none\|clients\|webui\|radio\|audio] [-- pytest args]` | Builds `asterism-host` and runs every DUT scenario against it, the running ASL3 reference VM, the local registration mock, a local statpost receiver and a simulated radio port (only `links` and STP-02 in `statpost` need the VM), failing on unexpected skips (`conformance/run-dut-suite`); what CI's `links (ASL3 reference peer)` job runs. See [Conformance](conformance.md#ways-to-run-it) |
| `fuzz [target\|all] [seconds] [libFuzzer options]` | Runs a cargo-fuzz target for `seconds` (default 60): `parse_frame` (default), `parse_ies`, `dns_wire`, `portmap_wire`, or `all` of them in turn. Extra options go to libFuzzer. See [Fuzzing](#fuzzing); what CI's `fuzz` jobs run |
| `deny [checks]` | `cargo deny check` on the host, `firmware/` and `fuzz/` workspaces with the one `deny.toml`: `advisories`, `licenses` and `sources` by default, or the checks you name. Uses the host toolchain for all three, so firmware needs no `esp-setup`. What CI's `deny` job runs |
| `esp-setup` | Installs the Xtensa Rust toolchain with espup, for the ESP32-S3 and the ESP32-S2 |
| `build-firmware [board] [cargo options]` | Release build of a board's crate: `e290` (default, `firmware/asterism-e290`) `generic` (`firmware/asterism-esp32s3-generic`) `nanit` (`firmware/asterism-nanit`) or `magtag` (`firmware/asterism-magtag`, built for `xtensa-esp32s2-espidf` with `partitions-4mb.csv`, and flashed with esptool); cargo options such as `--features display` are passed on. Writes the app image `<crate>.bin`, `partitions.bin` and `<crate>-merged.bin` (bootloader, partition table and app, flashed at 0x0). Then `firmware/tools/check_image_secrets.py` fails if the ELF, app image, merged image or bootloader contains a credential from `firmware/secrets.toml`, and `check_image_secrets_selftest.py` plants dummy credentials in copies of the images and fails unless the check catches every one. Last, `firmware/tools/ram_report.py` prints the image's static internal RAM (IRAM and DRAM), so a change shows up in review (`--top N` lists the largest symbols) |
| `flash [board] [--no-provision] [cargo options]` | Builds, flashes bootloader, `partitions.csv` and the app (to `ota_0`) with espflash and erases `otadata`, so the board boots what was flashed whatever earlier updates left, then runs `provision`. The MagTag is flashed with esptool instead, with `partitions-4mb.csv` (and `otadata` blanked the same way). `--no-provision` skips `provision`; everything else is still flashed. `board` as for `build-firmware`; other options (such as `--features display`) go to cargo |
| `provision` | `firmware/tools/provision.py`: writes the settings from `firmware/secrets.toml` (asking for missing ones on a terminal) into the `nvs` partition with `espflash write-bin` (or esptool). `--secrets PATH`, `--port P`, `--check`, `--flasher`, `--reset-admin-password` (otherwise it reads the board's NVS first and keeps the web UI admin password unless `web_admin_password` sets one). It also compares the board's settings with the file's and names, without values, what writing would discard; it asks on a terminal, `--yes` skips the question, and without a terminal it refuses unless `--yes`. `--export FILE` saves the board's non-secret settings in `secrets.toml` form. Also runs without devenv from a virtual environment with `firmware/tools/requirements-provision.txt` |
| `build-phrases --from-asl <dir>` | `firmware/tools/build_phrases.py`: builds an announcement phrase bank on this machine from a copy of your own ASL3 node's `sounds/en` (raw μ-law and GSM via ffmpeg, which devenv provides), levels it (peaks at or below -12 dBFS), trims it and writes `target/phrases-asl.bin`; lists the file used for each phrase and the phrases with none. `--out FILE`, `--listen WAV`. Never commit the sounds or the bank. See [Announcements](announcements.md) |
| `flash-phrases <bank>` | `firmware/tools/flash_phrases.py`: checks an announcement phrase bank (magic, version, CRC-32, fits) and writes it at the `phrases` partition's offset with `espflash write-bin` (or esptool); nothing else on the board changes. `--erase` erases the partition, `--where` prints offset and size, `--dry-run` prints the command only, `--port P`, `--flasher`. A synthetic test bank (tones, not speech): `cargo run -p asterism-plugin-announce --example phrasebank -- synth-bank test-bank.bin`. Also runs without devenv (standard library plus espflash or esptool) |
| `harden [plan\|keys\|build\|simulate\|apply\|upgrade\|check-build] [--mode release\|development] [--board generic\|e290\|nanit\|magtag] [--secure-boot]` | Opt-in flash encryption and encrypted settings, and with `--secure-boot` Secure Boot v2 (`firmware/tools/harden.py`). Only reports (the default `plan`), generates keys on this computer (`ASTERISM_HARDENING_DIR` moves them from `firmware/hardening.local`), builds into `firmware/target/hardened-<mode>` (`hardened-<mode>-secureboot`, with signed bootloader and app), or simulates the eFuse steps on a virtual eFuse file, unless `apply --execute` or `upgrade --execute` (a board hardened in development mode to release mode with Secure Boot), which burn eFuses after a typed confirmation. `build-firmware` runs `harden check-build`, which fails if a normal build would burn eFuses. See [Security](security.md#hardening). Secure Boot builds' bootloader logs nothing (it does not fit otherwise); for debugging a boot, see [Debugging a Secure Boot board's boot](security.md#secure-boot-v2) |
| `nodectl <command>` | `firmware/tools/nodectl.py`: controls a running node over the network through its web UI: `status`, `monitor`, `transceive`, `unlink`, `settings`, `set`, `restart`. Plain Python, also outside devenv. See [Controlling a node](agent-control.md) |
| `monitor` | Shows the board's serial output without restarting it (`firmware/tools/monitor.py`); `--reset` restarts it through `espflash reset` first, so the output starts with the boot log. `--seconds N` stops after N seconds, `--log FILE` saves a copy, `--port P` picks the port. Ctrl+C quits. Holds the port lock while it runs, so `flash`, `provision` and `flash-phrases` refuse instead of stalling (see Serial console) |

Run any of them without entering the shell with `devenv shell -- <command>`.

`deny` checks every workspace's dependencies against `deny.toml`: licences
compatible with BSD-3-Clause, no crate with a RustSec advisory
(vulnerable, unsound or unmaintained), and crates.io as the only source. CI
runs it on every pull request and weekly (new advisories appear without any
change here). An exception or ignored advisory goes in `deny.toml` with its
reason and date; today there are two licences: `libfuzzer-sys`'s NCSA (fuzz
targets only) and libgsm's TU-Berlin-2.0, for the GSM codec ported from it. Do not bump the pinned ESP crates just to clear an advisory
(see [Pinned versions](#pinned-versions)).

### Continuous integration

| Workflow | When | Jobs |
|---|---|---|
| `tests.yml` | Every pull request and push to `main` | `check` + `tests` (host), `deny`, `conformance`, `links` (`links.yml`), firmware builds |
| `fuzz.yml` | Every pull request and push to `main` (3 minutes per target); called by `weekly.yml` (30 minutes); by hand with any duration | `fuzz` for each target (see [Fuzzing](#fuzzing)) |
| `links.yml` | Called by `tests.yml` and `weekly.yml` | Every DUT scenario against the ASL3 reference VM; records the installed ASL3 packages in the job summary and the artifact (`asl3-versions.txt`) and compares them with `reference/asl3/verified-versions.txt` (a warning, or a failure when called with `fail-on-drift`) |
| `weekly.yml` | Tuesdays 06:41 UTC, or by hand (Actions → Weekly → Run workflow) | `links` against the latest ASL3 with `fail-on-drift`, `deny`, and the 30-minute `fuzz` pass |
| `release.yml` | A `v*` tag, or by hand | The release build (see below) |
| `semgrep.yml` | Every pull request, push to `main` and daily | Semgrep's static analysis |

ASL3 is not pinned: `reference/asl3/up` installs whatever the ASL3 apt repo
serves, on every `links` run. The weekly run makes a new ASL3 release visible
even when nothing is merged: it fails if a scenario fails or if the
packages differ from `reference/asl3/verified-versions.txt`. A failed
scheduled run shows as a failed **Weekly** run in the Actions tab, and
GitHub emails it to whoever last changed the workflow's `cron` line. After
a new ASL3 release passes the suite, review it and update
`verified-versions.txt` from the run's summary.

### Status screen images

The e-ink status screen has golden tests: `tests` fails if any scene in
`crates/asterism-plugin-display-status/tests/scenes/` renders differently
from its framebuffer in `tests/golden/`. After an intended change to the
screen, regenerate the goldens and the PNGs in `docs/images/display/` (panel
size and 3x), and look at every PNG before committing:

```sh
cargo run -p asterism-plugin-display-status --example render-scenes
```

### Bluetooth onboarding without a board

`crates/asterism-ble-onboard` holds the onboarding profile, validation and
state machine and is tested with `tests`. Its `fake-peripheral` example runs
that state machine behind a pipe; the conformance self-tests drive the
reference client (`firmware/tools/ble_onboard.py`) against it, and
`python3 firmware/tools/ble_fake_peripheral.py [--button]` serves the setup
page (`docs/setup/index.html`) with a stand-in for Web Bluetooth backed by
it, on http://localhost:8732/. Neither involves a radio. See
[Bluetooth LE onboarding](ble-onboarding.md).

Validation cases shared by the firmware and `provision.py` are in
`crates/asterism-ble-onboard/tests/validation-vectors.txt`; add a case
there when either changes.

## The host node (`asterism-host`)

`crates/asterism-platform-host` runs the core on a laptop: one thread, one
UDP socket. It is what the conformance harness tests and how node links are
tried against the ASL3 reference peer.

```sh
cargo run -p asterism-platform-host --bin asterism-host -- \
    --config crates/asterism-platform-host/example.toml [--echo] [--control] [--pcap out.pcap]
```

| Option | What it does |
|---|---|
| `--echo` | Adds a test echo leg: a single client hears itself 1 s after it unkeys |
| `--control` | Reads one command per line on stdin and answers on stdout: `connect <node> [transceive\|monitor]`, `disconnect <node>`, `disconnect-all`, `status` (one line of JSON), `quit`, and with a simulated radio the commands in [Configuration](configuration.md). Every node event is printed as `event ...`. For tests only |
| `--sim-clock` | With `--control`: the node's clock moves only on `advance <ms>`. For the simulated radio only |
| `--pcap <file>` | Records every datagram sent and received (synthetic IPv4/UDP headers; `tshark -d udp.port==4570,iax2`) |

The reference peer runs on macOS (Apple Silicon, HVF) and on Linux (KVM;
amd64 is what CI uses), with TCG as a slow fallback: see
[reference/asl3/README.md](../reference/asl3/README.md#hosts-and-accelerators).

Node links against the reference peer: run the host as node 1997 on UDP 4570
(the address the VM's `[nodes]` table gives 1997), with
`[nodes] 1998 = "127.0.0.1:4569"` and `auth = ["asl-node"]`, then
`connect 1998` on stdin, or `reference/asl3/ssh sudo asterisk -rx 'rpt fun
1998 *31997'` for the other direction. The link settings are in
[Plugins](plugins.md); the scenarios that automate this are in
[Conformance](conformance.md).

## Firmware

```sh
build-firmware e290              # or generic, nanit, magtag
flash e290                       # picks the port, or set ESPFLASH_PORT
monitor
```

The first build downloads and builds ESP-IDF, which takes 10 to 20 minutes.
Later builds take seconds to a couple of minutes.

The firmware workspace's settings:

| File | What it sets |
|---|---|
| `firmware/rust-toolchain.toml` | The `esp` toolchain |
| `firmware/.cargo/config.toml` | Target `xtensa-esp32s3-espidf`, `ldproxy` linker, build-std, the ESP-IDF version, where ESP-IDF is installed |
| `firmware/sdkconfig.defaults` | ESP-IDF options: 16 MB flash (QIO), 8 MB octal PSRAM, USB Serial/JTAG console, CA bundle, task stacks, internal-RAM savings (see [Heltec E290](platforms/heltec-e290.md#memory)) |
| `firmware/sdkconfig.defaults.esp32s2` | ESP-IDF options for the MagTag, read after `sdkconfig.defaults`: 4 MB flash, 2 MB quad PSRAM |
| `firmware/partitions.csv` | Flash layout, passed to espflash by `flash` |
| `firmware/partitions-4mb.csv` | The MagTag's 4 MB flash layout, converted to `partitions.bin` and written with esptool by `flash` |
| `firmware/espflash.toml` | Flash mode, size and frequency for espflash |

The three ESP32-S3 boards (16 MB flash, 8 MB octal PSRAM) share
`sdkconfig.defaults` and `partitions.csv`, and one ESP-IDF build in
`firmware/target` serves them. The MagTag (ESP32-S2, 4 MB flash, 2 MB quad
PSRAM) adds `sdkconfig.defaults.esp32s2` and uses `partitions-4mb.csv`.
Board differences (pins, LED, display) live in the board crate.

### Flash layout

| Partition | Size | Use |
|---|---|---|
| `nvs` | 64 KB | Config (written by `provision`) |
| `otadata` | 8 KB | Which app slot boots |
| `phy_init` | 4 KB | RF calibration |
| `nvs_keys` | 4 KB | Keys for encrypted NVS, on [hardened](security.md#hardening) boards only |
| `ota_0` | 3 MB | App slot A (development builds flash here) |
| `ota_1` | 3 MB | App slot B; updates alternate between the two ([Updates](updates.md)) |
| `phrases` | 256 KB at 0x620000 | Announcement phrase bank, raw (subtype `undefined`), memory-mapped at boot; written by `flash-phrases`. Erased or invalid: tones and CW |

The remaining flash (about 9.6 MB) is unallocated. A LittleFS partition for
web assets is planned.

The MagTag's 4 MB layout (`partitions-4mb.csv`) has the same `nvs`,
`otadata`, `phy_init` and `nvs_keys` at the same offsets, then two 1984 KB
app slots from 0x20000, and no `phrases` partition.

`phrases` was added after the app slots, so every earlier offset is
unchanged: `flash` writes the new table with the app (espflash is given
`partitions.csv`), and NVS settings survive. The firmware images never reach
it: the merged image ends well below 0x620000 (`build-firmware` checks this
with `flash_phrases.py --check-image`), so flashing firmware leaves a bank,
or an erased partition, as it was. A board that had something else at that
address (an older layout) reads it as no bank, because it fails the magic
and CRC check, and uses tones and CW; `flash-phrases --erase` clears it.
The subtype is `undefined` (0x06), ESP-IDF's subtype for custom data,
because espflash 4.7 cannot read a table with a numeric custom subtype such
as 0x40; the firmware finds the partition by its label.

The bootloader logs `E (29) boot: ota data partition invalid and no factory,
will try all partitions` on every boot. That is expected: `flash` erases
`otadata`, so the bootloader falls back to the first app slot. It goes
away after the first update, which writes `otadata`.

### Serial console

`monitor` attaches to the running board without restarting it: it opens the
port raw with HUPCL cleared and never sets DTR or RTS, so no reset edge
reaches the chip, and output starts wherever the board is (the node prints a
status line every 60 s). `monitor --reset` first restarts the board through
`espflash reset`, the same reset espflash does after flashing, so the output
starts with the boot log.

Restart the board only through espflash. Restarting it by toggling DTR/RTS
when the port is opened, which `monitor` used to do, left the USB console
dead several times on macOS: the bootloader's log ran to `boot: Disabling RNG
early entropy source...`, nothing followed, and the port answered nothing
more (no console, no reset, no flashing) until the board was unplugged, while
the node itself kept running. Ten `espflash reset` cycles and ten
attach/detach cycles of the new `monitor` did not reproduce it, but it has
since followed two espflash resets about 2 s apart, so keep resets few and
at least 10 s apart (#62; the cause is not known). If it happens, read
`usb_console` in the board's `/status.json` before replugging: it says
whether the computer still polls the port and whether console output is
waiting. A board that restarts by itself (a panic, an update) re-attaches
its USB port; `monitor` notices and carries on. `espflash monitor` is not
used either: on macOS it
leaves DTR asserted, which restarts the ESP32-S3 into its ROM download mode
(`boot:0x0 (DOWNLOAD(USB/UART0))`, "waiting for download").
**One tool on the port at a time.** macOS lets two processes open the
port. If `monitor` is reading it while espflash writes to the board, espflash
stalls, because the monitor takes the replies espflash waits for (one
`flash` sat for over an hour). So `monitor` holds an advisory lock on the
port for as long as it runs (`firmware/tools/portlock.py`: `flock` on
`$TMPDIR/asterism-port-<port>.lock`, released when the process exits, even
on a crash), and `flash`, `provision` and `flash-phrases` take the same lock while
espflash runs. A tool that finds the port taken refuses at once and names the holder,
for example `provision: error: /dev/cu.usbmodem1101 is in use by monitor
(pid 4242). Stop it first (Ctrl+C in its terminal), then try again.` Before
writing, `flash` and `provision` also ask `lsof` whether any other process
(`screen`, a monitor started some other way) has the port open. Stop the
monitor, flash, then start it again.

The cost is that backtraces are not decoded; decode one with
`xtensa-esp32s3-elf-addr2line` from `firmware/.embuild` against
`firmware/target/xtensa-esp32s3-espidf/release/asterism-<board>`. For the
MagTag use `xtensa-esp32s2-elf-addr2line` against
`firmware/target/xtensa-esp32s2-espidf/release/asterism-magtag`.

### Power saving is off

No power saving of any kind runs on a board (AGENTS.md, rule 9):
`firmware/sdkconfig.defaults` pins power management off (no automatic light
sleep, no dynamic frequency scaling), no tickless idle, nothing powered down
in light sleep, no Wi-Fi power management while disconnected, and a fixed
CPU clock at the chip's maximum, 240 MHz. Boards run at full capacity: the
crates on the 20 ms audio path build at `opt-level = 3` (the rest of the
image at `"s"`, so the MagTag's 1.94 MiB app slots still fit), and ESP-IDF's
own C code at `-O2` on the ESP32-S3 boards (`-Os` on the MagTag, whose flash
is too small for it). Wi-Fi modem sleep is a run-time setting: the platform turns it
off when Wi-Fi starts, checks it every 10 s, switches it off again with a
warning if anything turned it on, and the status line shows it (`Wi-Fi power
save off`). The one exception, by the maintainer's decision of 2026-11-30,
is the e-ink controller's own deep sleep between display updates, which
protects the panel and cannot delay packets or audio.

### Settings and secrets

The firmware image holds no credentials. Wi-Fi, node number, node password
and the client accounts live in the board's NVS partition, written by
`provision` (also the last step of `flash`) from the gitignored
`firmware/secrets.toml`; see [Configuration](configuration.md). `build.rs`
reads no secrets, and `build-firmware` checks every image for the values in
`firmware/secrets.toml`. NVS is not encrypted unless the board is
[hardened](security.md#hardening).

### Firmware structure

`firmware/asterism-platform-esp32` is the ESP32 platform library;
`firmware/asterism-e290` is the thin board binary for the E290 (pins, boot
report, LED), and `firmware/asterism-esp32s3-generic` the one for any
ESP32-S3 with 16 MB flash and 8 MB octal PSRAM (no fixed pins; an optional
status LED from `status_led_gpio` and onboarding button from `button_gpio`;
it shares the E290's boot report). The generic one is what releases ship.
`firmware/asterism-nanit` is the Nanit Light & Sound (speaker, lamp, clock,
top button), and `firmware/asterism-magtag` the Adafruit MagTag (ESP32-S2,
e-ink, speaker). All four link `firmware/asterism-plugin-ota-esp32` and
`firmware/asterism-plugin-webui-esp32`; all but the MagTag (no Bluetooth)
link `firmware/asterism-plugin-ble-onboard`.

| Thread | Core, priority | What it does |
|---|---|---|
| `node` | core 1, 20, task watchdog | Owns the node core; receives on the UDP socket and ticks the core every 20 ms from `esp_timer`; never blocks on HTTPS or on sending: it copies each outgoing datagram into the send ring and wakes `udp-send` |
| `udp-send` | core 0, 12 | Sends what `node` queued, in order, with `send_to` (about 1 ms each on the board, through lwIP's tcpip task). The ring (`crates/asterism-txqueue`, 8 KiB in PSRAM, stack in PSRAM) refuses a datagram when full, counted as `tx queue dropped` |
| `asl-validate` | core 1, 5 | HTTPS token checks for `allstar-public` logins (5 s deadline); bounded channels to `node` |
| `asl-register` | core 1, 4 | HTTPS registration with `register.allstarlink.org`, only with a node password; its replies' `Date` is the board's wall clock, for statpost |
| `asl-dns` | core 0, 4 | AllStarLink DNS lookups for node links (TXT over UDP) |
| `port-map` (only with the `port_mapping` setting on) | core 1, 3 | Asks the router for a forward and renews it ([Networking](networking.md#automatic-port-forwarding)) |
| `mesh-rx`, `mesh-say` (E290 with `--features mesh` and the `mesh` setting on) | core 0, 4 and core 1, 3 | Receive a MeshCore or Meshtastic channel; fetch its speech ([Mesh messages](mesh.md)) |
| `statpost` (only with the `statpost` setting on) | core 1, 3 | Status reports to the AllStarLink stats service ([Configuration](configuration.md#status-reports-statpost)), only while registered; reads the node thread's once-a-second snapshot and totals (12 KB stack in PSRAM) |
| `display` (only with `--features display`) | core 0, 2 | Renders the status screen and drives the e-ink panel over SPI; statuses arrive over a bounded channel, the newest wins |
| `onboard` (only during a window) | core 0, 3 | Bluetooth LE onboarding: runs the window clock, starts and stops NimBLE, writes applied settings to NVS (6 KB stack in PSRAM; NVS, Bluetooth start, the apply's writes and the restart run on a short-lived `onboard-io` thread with a 6 KB internal stack; Bluetooth stop runs on `onboard`); exits when the window closes. NimBLE's host thread (`nimble_host`, priority 21, 6 KB stack in PSRAM) and the controller task run only while a window is open, pinned to core 0 |
| `onboard-btn` (boards with a button) | core 0, 3 | Samples the onboarding button every 20 ms; a long press on an idle node opens a window and starts `onboard` (3 KB stack in PSRAM) |
| main task | core 0, 1 | Formats and logs node events and call-setup trace records (one line each, received over a bounded channel; the node and sender threads do not format them), a status and heap line every 60 s; keeps Wi-Fi up; LED; once a second, the update self-test and schedule (`Ota::each_second`) |
| `ota` (only during an update) | core 0, 3 | Receives or fetches an update and writes it to the inactive slot (12 KB stack in internal RAM, which flash writes need; least free stack on the status line as `ota`; the manifest's signature check runs on a short-lived `ota-verify` thread with a PSRAM stack); exits when the update ends. Holds the maintenance lock: starts only with no call or link up, and the node refuses new ones until it ends (15 minutes at most) |

On the single-core MagTag every thread runs on core 0, at the same
priorities.

ESP-IDF settings that matter for audio (`firmware/sdkconfig.defaults`):
`CONFIG_FREERTOS_HZ=1000` (the node thread's socket timeout is the tick
timer), `CONFIG_LWIP_UDP_RECVMBOX_SIZE=32`, Wi-Fi power save off at run time,
`CONFIG_ESP_TASK_WDT_PANIC=y`, and `CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC=y` (TLS
buffers in PSRAM). On the ESP32-S3 boards Wi-Fi's receive and transmit paths
run from IRAM; the MagTag keeps them in flash to save internal RAM.

The status line every 60 s reports, besides the node's counters: the worst
tick lateness since boot and in the last minute; datagrams sent, send errors,
`tx queue dropped` (refused because the send ring was full) and the most
bytes ever waiting in the ring; the least free stack of the
node's own threads and of ESP-IDF's tasks (`ESP-IDF task stacks, least
free`), which is what the stack sizes in `sdkconfig.defaults` are sized
from; and the heap, with internal totals that count ESP-IDF's 32 KiB DMA
reserve once.

## Pinned versions

| Component | Version | Pinned in |
|---|---|---|
| Host Rust | 1.100.1 | `rust-toolchain.toml` |
| Nightly Rust (fuzzing only) | nightly-2026-12-06 | `fuzz/rust-toolchain.toml` |
| Xtensa Rust (`esp`) | 1.100.0.0 | `esp-setup` in `devenv.nix` |
| ESP-IDF | v5.5.6 | `firmware/.cargo/config.toml` |
| esp-idf-svc | 0.54.2 | `firmware/Cargo.toml` |
| esp-idf-hal | 0.48.0 | `firmware/Cargo.toml` |
| esp-idf-sys | 0.39.0 | `firmware/Cargo.toml` |
| embuild | 0.33.7 | `firmware/Cargo.toml` |
| ed25519-dalek (update signatures) | 3.0.0 | `crates/asterism-plugin-ota/Cargo.toml` |
| esp-idf-nvs-partition-gen (used by `provision`) | 0.4.0 | ESP-IDF v5.5.6's Python environment in `firmware/.embuild`; `firmware/tools/requirements-provision.txt` for use without devenv |
| esptool (flashing the MagTag) | 5.7.0 | nixpkgs |
| esptool (flashing and provisioning without devenv) | 5.7.0 | `firmware/tools/requirements-provision.txt` |
| bleak (the Bluetooth onboarding reference client, `firmware/tools/ble_onboard.py`) | 3.1.0 | `firmware/tools/requirements-ble.txt` |
| GitHub Actions | checkout v7.0.1, install-nix-action v32.1.0, cache (and cache/restore, cache/save) v6.1.0, upload-artifact v7.0.2, download-artifact v8.0.2, attest-build-provenance v4.2.2, each by full commit SHA with the version in a comment; semgrep's container image 1.188.0 by digest | `.github/workflows/*.yml` |
| devenv in CI | 2.4.0, from the nixpkgs revision that `devenv.lock` locks (move the two together) | `nix profile install` in `.github/workflows/*.yml` |
| nixpkgs | nixpkgs-unstable, locked in `devenv.lock` | `devenv.yaml` |
| espflash | 4.7.0 | nixpkgs |
| espup | 0.19.0 | nixpkgs |
| cargo-fuzz | 0.13.2 | nixpkgs |
| cargo-deny | 0.22.2 | nixpkgs |
| Python | 3.15.2, with pytest 9.1.1, pytest-asyncio 1.4.1.post1, pyserial 3.5 | nixpkgs |
| QEMU | 11.1.2 | nixpkgs |
| cdrtools (mkisofs, for the reference VM's cloud-init seed) | 3.02a09 | nixpkgs |
| ASL3 packages in the reference VM | Not pinned: the latest from the ASL3 apt repo; last verified versions in `reference/asl3/verified-versions.txt` | `reference/asl3/guest/provision.sh` |
| Debian cloud image for the ASL3 reference VM | `debian-13-generic-{arm64,amd64}.qcow2` from `trixie/latest`, checked against Debian's `SHA512SUMS` (not pinned to a dated build) | `reference/asl3/lib.sh` |
| tcpdump / tshark | 4.99.7 / 4.6.10 | nixpkgs |
| ffmpeg-headless (`build-phrases`) | 9.0.2 | nixpkgs |

ESP-IDF v5.5.6 is the newest v5.5 patch release (esp-idf-sys 0.39's default
is v5.5.5). ESP-IDF v6 is supported by those crates too, but switches the C
library to picolibc and needs `--cfg espidf_picolibc` in the rustflags; moving
to it is a deliberate change.
The four ESP crates move together.

`firmware/tools/requirements-provision.txt` and `requirements-ble.txt` lock
every package with hashes, so pip refuses anything else. To change a version,
edit the `.in` file beside it, then lock again with packages at least a week
old, and put the comment at the top of the `.txt` file back:

```sh
cd firmware/tools
uv pip compile --universal --python-version 3.10 --generate-hashes --no-annotate \
  --exclude-newer "7 days" requirements-provision.in -o requirements-provision.txt
```

## Versions and releases

Asterism has one version, `[workspace.package] version` in the root
`Cargo.toml`. Every host crate inherits it (`version.workspace = true`). The
firmware workspace cannot inherit across workspaces, so `firmware/Cargo.toml`
repeats it and its crates inherit that; `check` runs
`firmware/tools/version.py`, which fails if the two differ or a crate sets
its own. The firmware logs it at boot (`Asterism 0.1.1 on …`).

A release is the generic ESP32-S3 firmware (`asterism-esp32s3-generic`),
built by `.github/workflows/release.yml`. Board builds such as the E290 stay
in the repo but are not release artifacts. The workflow builds from scratch
(no cache), runs the image secret check and its self-test on the files it
ships, writes `SHA256SUMS`, records build provenance with GitHub artifact
attestations, and creates a **draft** release with the merged image, the
app, bootloader and partition table images, the ELF, the signed update
package (`asterism-esp32s3-generic-ota.bin`, fetched by boards) and its
manifest, and `SHA256SUMS`.

### Release signing

Release images embed the release public key,
`firmware/keys/ota-release.pub.pem`, and the release workflow signs each
update package's manifest with its private half. The workflow's `sign` job
is the only job in the `release-signing` environment, which holds the
`OTA_SIGNING_KEY` secret and needs the maintainer's approval for each run.
It runs OpenSSL and `.github/scripts/sign-manifest.sh` only (no build, no
project code), writes the key to a mode-600 temporary file for one
`openssl pkeyutl -sign` call, removes it, and checks the signature against
the public key in the image. A tag build fails if the public key file is
missing, if it is the development key, if the image does not hold it, if the
image holds the development key, or if the secret is missing. A manual run
of the workflow (a dry run) signs with the development key instead, with no
environment or secret; `tests.yml` does the same on every pull request and
runs the board's checks on the result.

Once, before the first signed release (maintainer only):

1. On a trusted computer, make the key pair (OpenSSL 3 or later):

   ```sh
   umask 077
   openssl genpkey -algorithm ed25519 -out asterism-ota-release.pem
   openssl pkey -in asterism-ota-release.pem -pubout -out firmware/keys/ota-release.pub.pem
   ```

   (`cargo run -p asterism-ota-tool -- keygen --private asterism-ota-release.pem
   --public firmware/keys/ota-release.pub.pem` does the same.)
2. In the repository's Settings → Environments, create the environment
   `release-signing`: add yourself under "Required reviewers" (leave
   "Prevent self-review" unticked: you are the only reviewer), and under
   "Deployment branches and tags" choose "Selected branches and tags" and
   add a tag rule `v*`, so only release tags can reach the key.
3. In that environment (not as a repository secret), add the secret
   `OTA_SIGNING_KEY` with the whole contents of `asterism-ota-release.pem`,
   `-----BEGIN PRIVATE KEY-----` and `-----END PRIVATE KEY-----` lines
   included:

   ```sh
   gh secret set OTA_SIGNING_KEY --env release-signing < asterism-ota-release.pem
   ```

4. Keep an offline backup of `asterism-ota-release.pem` (boards built with
   this public key accept updates only from it; losing it means every board
   needs one USB flash with a new key), then delete the working copy.
5. Commit `firmware/keys/ota-release.pub.pem` through a pull request.

To replace the key, repeat with a new pair: boards running a release built
with the old key accept the first release signed with the new one only by
override or a USB flash, so announce it in that release's notes.

### Cutting a release

1. Bump the version in both `Cargo.toml` and `firmware/Cargo.toml` (and the
   lock files: `cargo update -w` in the root, `firmware/` and `fuzz/`), rewrite
   "What's new" in `.github/release-notes.md`, run everything CI runs, and
   merge that change to `main`.
2. Optional: run the Release workflow by hand on `main` (Actions → Release
   → Run workflow). That dry run builds and uploads the files as a workflow
   artifact and creates no release.
3. Tag the merge commit and push the tag: `git tag -s v<version> && git push
   origin v<version>`. The workflow refuses a tag that is not
   `v<version>`.
4. Approve the `sign` job when GitHub asks (the `release-signing`
   environment), after checking the run is for the tag you pushed.
5. Review the draft release: the notes (from `.github/release-notes.md`,
   with the checksums appended), the attached files, and the provenance
   (`gh attestation verify <file> --repo pid1/asterism`). Edit the notes
   for anything new in this release, then publish it.

## Fuzzing

The parsers that take untrusted bytes have cargo-fuzz targets in `fuzz/`
(its own workspace, on the nightly pinned in `fuzz/rust-toolchain.toml`,
which rustup installs on first use):

| Target | What it feeds | What it checks |
|---|---|---|
| `parse_frame` | Any bytes to `Frame::parse` (one UDP datagram) | No panic; every decoded IE re-encodes; a parsed frame re-encodes and parses back to itself |
| `parse_ies` | Any bytes as an IE payload (`IeIter`, `Ie::decode`) | No panic; every decoded IE re-encodes and decodes back to itself; the iterator consumes the payload or reports an error, and `ie::validate` agrees |
| `dns_wire` | Any bytes as the DNS reply for node 123456 (`asterism-plugin-lookup-asl-dns::wire`) | No panic |
| `portmap_wire` | Any bytes as a router's PCP or NAT-PMP datagram, SSDP reply, HTTP reply, UPnP device description or URL (`asterism-portmap`) | No panic |
| `mesh_wire` | Any bytes as a MeshCore or Meshtastic packet, as a message's text and as a channel key (the mesh listener's crates) | No panic; a sentence to speak stays within its limit |

```sh
fuzz                    # parse_frame for 60 s
fuzz all 300            # each target for 5 minutes
fuzz dns_wire 60 -jobs=4
```

Each run starts from the committed seeds in `fuzz/seeds/<target>/` and the
local corpus in `fuzz/corpus/<target>/` (gitignored), and adds what it finds
to the corpus. The seeds are the frames of the conformance captures: the UDP
payloads of the committed pcap and the ASL3 link and client sessions rebuilt
from their decoded IEs, plus DNS replies shaped like the unit tests'.
`fuzz/make-seeds` regenerates them.

A crash stops the run, fails the command and writes the input to
`fuzz/artifacts/<target>/crash-<sha1>`. Reproduce it with
`cd fuzz && cargo fuzz run <target> artifacts/<target>/crash-<sha1>`,
shrink it with `cargo fuzz tmin`, fix the parser, and add the input as a
unit test next to the parser.

CI (`.github/workflows/fuzz.yml`) runs every target for 3 minutes on each
pull request and push to `main`, and for 30 minutes in the Weekly workflow
(Tuesdays; or Actions → Fuzz → Run workflow with any duration). The corpus is
minimised and cached between runs. A crash fails the job and uploads the
reproducer as the `fuzz-crash-<target>-<attempt>` artifact; the job log also
shows it as a hex dump.

Not fuzzed yet (*planned*): the registration reply parser in
`asterism-plugin-reg-asl-http` and the host `--control` line parser.

## Rules

- **The core fails closed.** No auth plugin means no inbound connections.
- **No secrets in logs, commits or docs.** Example node number `123456`.
- **Live tests use only your own node.** Never key up anyone else's.
- **`asterism-core` stays platform-agnostic.**
- **Run everything CI runs** before opening a PR.

The full rules for AI agents are in [AGENTS.md](../AGENTS.md).
