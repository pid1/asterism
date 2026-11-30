# Development

Asterism is two Cargo workspaces and a Python harness, all run from one
[devenv](https://devenv.sh) shell:

- the **host workspace** at the repo root (`crates/*`): the core and anything
  else that builds on a laptop, on the pinned stable Rust;
- the **firmware workspace** in `firmware/`: one binary per board, built with
  the Xtensa Rust toolchain and ESP-IDF;
- the **conformance harness** in `conformance/` (Python 3.12, pytest).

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
| Xtensa Rust (`esp` toolchain) and its clang | `~/.rustup/toolchains/esp`, symlink `~/.espup/esp-clang` | `esp-setup` (espup) |
| espup's environment file (`LIBCLANG_PATH`) | `.devenv/export-esp.sh`, loaded by the shell | `esp-setup` |
| ESP-IDF, its GCC, CMake, Ninja and Python env | `firmware/.embuild/` (gitignored, about 4.5 GB) | embuild, on the first firmware build |
| Everything else (espflash, ldproxy, cargo-fuzz, cargo-deny, Python, QEMU, tcpdump, tshark) | Nix store | devenv |

The shell unsets `IDF_PATH`, so an ESP-IDF installed elsewhere (for example an
old `~/esp/esp-idf` or `~/.espressif`) is never used. To start the firmware
toolchain from scratch, delete `firmware/.embuild` and `firmware/target`.

## Commands

| Command | What it does |
|---|---|
| `check` | `cargo fmt --check` and `cargo clippy --all-targets -D warnings` on the host workspace, `cargo fmt --check` on firmware |
| `check-firmware` | `cargo clippy -D warnings` on the firmware workspace |
| `tests` | `cargo test --workspace` (host); extra arguments are passed on. Not `test`, which is a shell builtin. `devenv test` runs `check` then `tests` |
| `conformance` | `python -m pytest` in `conformance/`; extra arguments are passed on |
| `esp-setup` | Installs the Xtensa Rust toolchain with espup |
| `build-firmware [board]` | Release build of `firmware/asterism-<board>` (default `e290`), then `firmware/tools/check_image_secrets.py`: fails if the ELF, app image or bootloader contains a credential from `firmware/secrets.toml` |
| `flash [board] [--no-provision]` | Builds, flashes bootloader, `partitions.csv` and the app with espflash, then runs `provision`. `--no-provision` flashes the app only |
| `provision` | `firmware/tools/provision.py`: writes the settings from `firmware/secrets.toml` (asking for missing ones on a terminal) into the `nvs` partition with `espflash write-bin`. `--secrets PATH`, `--port P`, `--check` |
| `monitor` | Restarts the board and shows its serial output from the boot log on (`firmware/tools/monitor.py`). `--seconds N` stops after N seconds, `--log FILE` saves a copy, `--port P` picks the port. Ctrl+C quits |

Run any of them without entering the shell with `devenv shell -- <command>`.

`cargo deny check licenses` checks that dependencies are BSD-3-Clause
compatible (`deny.toml`). CI runs it on the host workspace.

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
| `--control` | Reads one command per line on stdin and answers on stdout: `connect <node> [transceive\|monitor]`, `disconnect <node>`, `disconnect-all`, `status` (one line of JSON), `quit`. Every node event is printed as `event ...`. For tests only |
| `--pcap <file>` | Records every datagram sent and received (synthetic IPv4/UDP headers; `tshark -d udp.port==4570,iax2`) |

Node links against the reference peer: run the host as node 1997 on UDP 4570
(the address the VM's `[nodes]` table gives 1997), with
`[nodes] 1998 = "127.0.0.1:4569"` and `auth = ["asl-node"]`, then
`connect 1998` on stdin, or `reference/asl3/ssh sudo asterisk -rx 'rpt fun
1998 *31997'` for the other direction. The link settings are in
[Plugins](plugins.md); the scenarios that automate this are in
[Conformance](conformance.md).

## Firmware

```sh
build-firmware e290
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
| `firmware/sdkconfig.defaults` | ESP-IDF options: 16 MB flash (QIO), 8 MB octal PSRAM, USB Serial/JTAG console, CA bundle, task stacks |
| `firmware/partitions.csv` | Flash layout, passed to espflash by `flash` |
| `firmware/espflash.toml` | Flash mode, size and frequency for espflash |

### Flash layout

| Partition | Size | Use |
|---|---|---|
| `nvs` | 64 KB | Config (planned) |
| `otadata` | 8 KB | Which app slot boots |
| `phy_init` | 4 KB | RF calibration |
| `nvs_keys` | 4 KB | Keys for encrypted NVS (planned) |
| `ota_0` | 3 MB | App slot A (development builds flash here) |
| `ota_1` | 3 MB | App slot B (OTA, planned) |

The remaining flash is unallocated. A LittleFS partition for audio clips and
web assets is planned.

The bootloader logs `E (29) boot: ota data partition invalid and no factory,
will try all partitions` on every boot. That is expected: `flash` does not
write `otadata`, so the bootloader falls back to the first app slot. It goes
away when OTA (planned) writes `otadata`.

### Serial console

`monitor` opens the port with DTR and RTS deasserted, which restarts the
ESP32-S3 into a normal boot, so you always see the boot log. It is a small
pyserial script rather than `espflash monitor`: on macOS, `espflash monitor`
(even with `--no-reset`) leaves DTR asserted when it opens the port, which
restarts the ESP32-S3 into its ROM download mode (`boot:0x0
(DOWNLOAD(USB/UART0))`, "waiting for download") and nothing more is printed.
The cost is that backtraces are not decoded; decode one with
`xtensa-esp32s3-elf-addr2line` from `firmware/.embuild` against
`firmware/target/xtensa-esp32s3-espidf/release/asterism-<board>`.

### Settings and secrets

The firmware image holds no credentials. Wi-Fi, node number, node password
and the optional test client live in the board's NVS partition, written by
`provision` (also the last step of `flash`) from the gitignored
`firmware/secrets.toml`; see [Configuration](configuration.md). `build.rs`
reads no secrets, and `build-firmware` checks every image for the values in
`firmware/secrets.toml`. NVS is not encrypted yet.

### Firmware structure

`firmware/asterism-platform-esp32` is the ESP32 platform library;
`firmware/asterism-e290` is the thin board binary (pins, boot report, LED).

| Thread | Core, priority | What it does |
|---|---|---|
| `node` | core 1, 20, task watchdog | Owns the UDP socket and the node core; ticks it every 20 ms from `esp_timer`; never blocks on HTTPS |
| `asl-validate` | core 0, 5 | HTTPS token checks for `allstar-public` logins (5 s deadline); bounded channels to `node` |
| `asl-register` | core 0, 4 | HTTPS registration with `register.allstarlink.org`, only with a node password |
| main task | core 0, 1 | Logs node events (one line each, received over a bounded channel), a status and heap line every 60 s; keeps Wi-Fi up; LED |

ESP-IDF settings that matter for audio (`firmware/sdkconfig.defaults`):
`CONFIG_FREERTOS_HZ=1000` (the node thread's socket timeout is the tick
timer), `CONFIG_LWIP_UDP_RECVMBOX_SIZE=32`, Wi-Fi power save off at run time,
`CONFIG_ESP_TASK_WDT_PANIC=y`, and `CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC=y` (TLS
buffers in PSRAM).

## Pinned versions

| Component | Version | Pinned in |
|---|---|---|
| Host Rust | 1.100.1 | `rust-toolchain.toml` |
| Xtensa Rust (`esp`) | 1.97.0.0 | `esp-setup` in `devenv.nix` |
| ESP-IDF | v5.5.5 | `firmware/.cargo/config.toml` |
| esp-idf-svc | 0.54.2 | `firmware/Cargo.toml` |
| esp-idf-hal | 0.48.0 | `firmware/Cargo.toml` |
| esp-idf-sys | 0.39.0 | `firmware/Cargo.toml` |
| embuild | 0.33.7 | `firmware/Cargo.toml` |
| esp-idf-nvs-partition-gen (used by `provision`) | 0.1.9 | ESP-IDF v5.5.5's Python environment in `firmware/.embuild` |
| nixpkgs | nixpkgs-unstable, locked in `devenv.lock` | `devenv.yaml` |
| espflash | 4.7.0 | nixpkgs |
| espup | 0.19.0 | nixpkgs |
| cargo-fuzz | 0.13.2 | nixpkgs |
| cargo-deny | 0.22.2 | nixpkgs |
| Python | 3.12.16, with pytest 9.1.1, pytest-asyncio 1.4.1, pyserial 3.5 | nixpkgs |
| QEMU | 11.1.2 | nixpkgs |
| tcpdump / tshark | 4.99.7 / 4.6.10 | nixpkgs |

ESP-IDF v5.5.5 is esp-idf-sys 0.39's default. ESP-IDF v6 is supported by those
crates too, but switches the C library to picolibc and needs
`--cfg espidf_picolibc` in the rustflags; moving to it is a deliberate change.
The four ESP crates move together.

## Fuzzing

`cargo-fuzz` needs nightly Rust, which rustup installs on first use:

```sh
cd fuzz && cargo +nightly fuzz run <target>
```

## Rules

- **The core fails closed.** No auth plugin means no inbound connections.
- **No secrets in logs, commits or docs.** Example node number `123456`.
- **Live tests use only your own node.** Never key up anyone else's.
- **`asterism-core` stays platform-agnostic.**
- **Run everything CI runs** before opening a PR.

The full rules for AI agents are in [AGENTS.md](../AGENTS.md).
