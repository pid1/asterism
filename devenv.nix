{ pkgs, lib, config, ... }:

let
  root = config.env.DEVENV_ROOT;
  # Boards that have a firmware crate: e290 (firmware/asterism-e290),
  # generic (firmware/asterism-esp32s3-generic, the release build), nanit
  # (firmware/asterism-nanit) and magtag (firmware/asterism-magtag, the one
  # ESP32-S2 board).
  defaultBoard = "e290";
  # Sets $crate from $board, and the chip settings: $chip, $target (the
  # Rust target), $flash_size and $partitions. The MagTag is an ESP32-S2
  # with 4 MB of flash; MCU and ESP_IDF_SYS_ROOT_CRATE are exported for it
  # so esp-idf-sys builds ESP-IDF for the S2 (firmware/.cargo/config.toml
  # sets the S3 ones, which an exported variable overrides).
  boardCrate = ''
    case "$board" in
      generic) crate=asterism-esp32s3-generic ;;
      *) crate="asterism-$board" ;;
    esac
    chip=esp32s3; flash_size=16mb; partitions=partitions.csv
    if [ "$board" = magtag ]; then
      chip=esp32s2; flash_size=4mb; partitions=partitions-4mb.csv
      export MCU=esp32s2 ESP_IDF_SYS_ROOT_CRATE=asterism-magtag
      # The bootloader half of the startup recorder: esp-idf-sys copies it
      # into the ESP-IDF project it builds.
      export ESP_IDF_GLOB_MAGTAG_BASE="${root}/firmware/asterism-magtag/idf"
      export ESP_IDF_GLOB_MAGTAG_FILES="bootloader_components/**/*.*"
    fi
    target="xtensa-$chip-espidf"
  '';
in
{
  # Rust comes from rustup, not from Nix: the ESP32-S3 needs the Xtensa fork
  # of rustc (the "esp" toolchain), which only espup installs, and rustup is
  # what lets rust-toolchain.toml pick "esp" in firmware/ and the pinned
  # stable everywhere else. Toolchains live in ~/.rustup and ~/.cargo, outside
  # the repo. `esp-setup` installs the Xtensa one.
  packages = with pkgs; [
    git
    curl
    rustup
    espup
    espflash
    # esptool flashes the MagTag (ESP32-S2): espflash cannot reset the S2's
    # USB console into download mode. esptool 5.x, as
    # firmware/tools/requirements-provision.txt pins. Only its command: the
    # package's own Python must not shadow the one below.
    (writeShellScriptBin "esptool" ''exec ${esptool}/bin/esptool "$@"'')
    ldproxy
    cargo-fuzz
    cargo-deny
    uv # `visqol-setup` only
    # pytest for conformance/ (see its pyproject.toml), pyserial for the
    # serial monitor.
    (python315.withPackages (ps: [ ps.pytest ps.pytest-asyncio ps.pyserial ]))
    qemu
    cdrtools # mkisofs, for the reference VM's cloud-init seed
    tcpdump
    wireshark-cli
    ffmpeg-headless # decodes the AllStar .gsm sound files for `build-phrases`
  ];

  env = {
    # ESP-IDF (fetched and built by embuild on the first firmware build) goes in
    # firmware/.embuild, never ~/.espressif or an older system ESP-IDF.
    ESP_IDF_TOOLS_INSTALL_DIR = "workspace";
  };

  scripts = {
    # One-time: the Xtensa Rust toolchain for the ESP32-S3. `--std` skips the
    # bare-metal GCC; std builds use the GCC that ESP-IDF installs.
    esp-setup.exec = ''
      espup install --targets esp32s3,esp32s2 --std --toolchain-version 1.100.0.0 \
        --export-file "${root}/.devenv/export-esp.sh" "$@"
      echo "✓ Xtensa toolchain installed in ''${RUSTUP_HOME:-$HOME/.rustup}/toolchains/esp"
    '';

    # fmt + clippy (-D warnings) for the host workspace, and fmt for firmware/
    # and fuzz/.
    # Firmware clippy needs the ESP-IDF build, so it is its own command.
    check.exec = ''
      set -e
      cd "${root}"
      cargo fmt --all --check
      cargo clippy --workspace --all-targets -- -D warnings
      # rustfmt from the pinned host toolchain, so this works before esp-setup.
      host_toolchain=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
      (cd firmware && RUSTUP_TOOLCHAIN="$host_toolchain" cargo fmt --all --check)
      (cd fuzz && RUSTUP_TOOLCHAIN="$host_toolchain" cargo fmt --all --check)
      python firmware/tools/version.py >/dev/null   # one version for both workspaces
      echo "✓ check passed (host fmt + clippy, firmware and fuzz fmt). Firmware clippy: check-firmware"
    '';

    check-firmware.exec = ''
      set -e
      cd "${root}/firmware"
      cargo clippy --workspace --exclude asterism-magtag -- -D warnings
      cargo clippy -p asterism-e290 --features display -- -D warnings
      cargo clippy -p asterism-e290 --features display,mesh -- -D warnings
      # Test only: the codec timing hook (issue #19).
      cargo clippy -p asterism-e290 --features codec-bench -- -D warnings
      # A build with no auth plugin (AUTH-00 on hardware, #8).
      cargo clippy -p asterism-esp32s3-generic --features no-auth -- -D warnings
      # The MagTag only builds for the ESP32-S2.
      MCU=esp32s2 ESP_IDF_SYS_ROOT_CRATE=asterism-magtag \
        ESP_IDF_GLOB_MAGTAG_BASE="${root}/firmware/asterism-magtag/idf" \
        ESP_IDF_GLOB_MAGTAG_FILES="bootloader_components/**/*.*" \
        cargo clippy -p asterism-magtag --target xtensa-esp32s2-espidf -- -D warnings
      echo "✓ firmware clippy passed"
    '';

    # Named `tests`, not `test`: the shell's `test` builtin would always win.
    tests.exec = ''
      cd "${root}" && cargo test --workspace "$@"
    '';

    conformance.exec = ''
      cd "${root}/conformance" && python -m pytest "$@"
    '';

    # visqol-setup: the speech scorer for AUD-01 (docs/conformance.md), in a
    # virtual environment of its own under target/ with its own Python, from
    # the hash-pinned conformance/visqol/requirements.txt. conformance-suite
    # finds it there (--no-deps: libsvm is left out on purpose, see there); a plain `conformance` run takes ASTERISM_VISQOL_PYTHON.
    visqol-setup.exec = ''
      set -e
      venv="${root}/target/visqol-venv"
      env -u PYTHONPATH uv venv --quiet --clear --managed-python --python 3.13 "$venv"
      env -u PYTHONPATH uv pip install --quiet --python "$venv/bin/python" --require-hashes \
        --no-deps --only-binary :all: -r "${root}/conformance/visqol/requirements.txt"
      echo "$venv/bin/python"
    '';

    # conformance-suite [links|registration|statpost|md5|none|clients|webui|radio|audio ...] [-- pytest args]:
    # every DUT scenario (but BR-03, ten minutes) against a fresh
    # asterism-host, the running ASL3 reference VM (reference/asl3/up), the
    # local registration mock and statpost receiver, and a simulated radio;
    # unexpected skips fail. What CI's links job runs.
    conformance-suite.exec = ''
      "${root}/conformance/run-dut-suite" "$@"
    '';

    # fuzz [target|all] [seconds] [libFuzzer options]   (default parse_frame,
    # 60 s). Runs a cargo-fuzz target on the nightly pinned in
    # fuzz/rust-toolchain.toml, starting from the committed seeds
    # (fuzz/seeds/<target>) and the local corpus (fuzz/corpus/<target>, not
    # committed), which collects what the run finds. A crash fails the run
    # and leaves the input in fuzz/artifacts/<target>/. What CI's fuzz job runs.
    fuzz.exec = ''
      set -e
      cd "${root}/fuzz"
      target="''${1:-parse_frame}"
      [ $# -gt 0 ] && shift
      seconds="''${1:-60}"
      [ $# -gt 0 ] && shift
      if [ "$target" = all ]; then targets=$(cargo fuzz list); else targets="$target"; fi
      for t in $targets; do
        mkdir -p "corpus/$t" "seeds/$t"
        echo "fuzz: $t for $seconds s"
        cargo fuzz run "$t" "corpus/$t" "seeds/$t" -- \
          -max_total_time="$seconds" -timeout=10 -rss_limit_mb=2048 \
          -print_final_stats=1 "$@"
      done
    '';

    # deny [checks]: cargo deny on all three workspaces (host, firmware/,
    # fuzz/) with the one deny.toml; checks default to advisories, licenses
    # and sources. Runs cargo with the host toolchain everywhere (it only
    # needs `cargo metadata`), so firmware needs no esp-setup. CI's deny job.
    deny.exec = ''
      cd "${root}"
      host_toolchain=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
      checks=("$@")
      [ ''${#checks[@]} -gt 0 ] || checks=(advisories licenses sources)
      status=0
      for ws in . firmware fuzz; do
        echo "cargo deny ($ws): ''${checks[*]}"
        RUSTUP_TOOLCHAIN="$host_toolchain" cargo deny --manifest-path "$ws/Cargo.toml" \
          --config deny.toml check "''${checks[@]}" || status=1
      done
      [ $status -eq 0 ] && echo "✓ cargo deny passed on all three workspaces"
      exit $status
    '';

    # build-firmware [board] [cargo options]   (default e290), e.g.
    # `build-firmware e290 --features display`.
    # Writes the app image, partitions.bin and a merged image (bootloader,
    # partition table and app, flashed at 0x0). The images hold no
    # credentials (config is in NVS); when a secrets file exists, the build is
    # checked for its values, and the check itself is tested with dummy ones.
    build-firmware.exec = ''
      set -e
      board="''${1:-${defaultBoard}}"
      [ $# -gt 0 ] && shift
      ${boardCrate}
      cd "${root}/firmware"
      cargo build --release -p "$crate" --target "$target" "$@"
      out=target/$target/release
      espflash save-image -S --chip "$chip" --flash-size "$flash_size" "$out/$crate" "$out/$crate.bin" >/dev/null
      espflash partition-table -S --to-binary -o "$out/partitions.bin" "$partitions"
      espflash save-image -S --chip "$chip" --flash-size "$flash_size" --merge --skip-padding \
        --bootloader "$out/bootloader.bin" --partition-table "$partitions" \
        "$out/$crate" "$out/$crate-merged.bin" >/dev/null
      python tools/check_image_secrets.py "$out/$crate" "$out/$crate.bin" "$out/$crate-merged.bin" "$out/bootloader.bin"
      python tools/check_image_secrets_selftest.py "$out/$crate.bin" "$out/$crate-merged.bin"
      python tools/ram_report.py "$out/$crate"
      # The merged image must end below the phrase-bank partition, so
      # flashing it never touches a bank (or leaves an erased one erased).
      # The MagTag's 4 MB layout has no phrase bank.
      if [ "$board" != magtag ]; then
        python tools/flash_phrases.py --check-image "$out/$crate-merged.bin"
      fi
      python tools/harden.py check-build "$out"   # a normal build burns no eFuses
      echo "✓ firmware/$out/$crate"
    '';

    # flash [board] [--no-provision] [cargo options]   (default e290), e.g.
    # `flash e290 --features display --no-provision`. Builds, flashes
    # bootloader, partition table and app, then provisions NVS from
    # firmware/secrets.toml (asking for anything missing). Set ESPFLASH_PORT to
    # skip port selection.
    flash.exec = ''
      set -e
      board="${defaultBoard}"; provision=1; cargo_args=()
      while [ $# -gt 0 ]; do
        case "$1" in
          --no-provision) provision=0 ;;
          --features) cargo_args+=("$1" "$2"); shift ;;
          -*) cargo_args+=("$1") ;;
          *) board="$1" ;;
        esac
        shift
      done
      ${boardCrate}
      cd "${root}/firmware"
      if [ "$provision" = 1 ]; then python tools/provision.py --check; fi
      cargo build --release -p "$crate" --target "$target" "''${cargo_args[@]}"
      out=target/$target/release
      # Under the port lock: refuses while `monitor` (or anything else) has
      # the port open, instead of stalling (portlock.py, #62). The app goes
      # to ota_0; otadata is erased so the bootloader boots exactly what was
      # flashed (left over from updates, it could name ota_1 or an aborted
      # image instead).
      if [ "$board" = magtag ]; then
        # esptool: bootloader (0x1000 on the S2), partition table, otadata
        # blanked (0x19000) and the app in ota_0 (0x20000). Its watchdog
        # reset is the one that restarts the S2 out of download mode.
        # The headers are written as built ("keep"), as in the merged image.
        espflash partition-table -S --to-binary -o "$out/partitions.bin" "$partitions"
        espflash save-image -S --chip "$chip" --flash-size "$flash_size" "$out/$crate" "$out/$crate.bin" >/dev/null
        python -c "import sys; sys.stdout.buffer.write(b'\xff' * 0x2000)" > "$out/otadata-blank.bin"
        python tools/portlock.py run --purpose flash -- esptool --chip "$chip" \
          ''${ESPFLASH_PORT:+--port "$ESPFLASH_PORT"} --after watchdog-reset write-flash \
          --flash-mode keep --flash-freq keep --flash-size keep \
          0x1000 "$out/bootloader.bin" 0x8000 "$out/partitions.bin" \
          0x19000 "$out/otadata-blank.bin" 0x20000 "$out/$crate.bin"
      else
        python tools/portlock.py run --purpose flash -- espflash flash --non-interactive \
          --bootloader "$out/bootloader.bin" \
          --partition-table "$partitions" \
          --target-app-partition ota_0 --erase-parts otadata \
          "$out/$crate"
      fi
      if [ "$provision" = 1 ]; then
        if [ "$board" = magtag ]; then python tools/provision.py --flasher esptool; else python tools/provision.py; fi
      fi
    '';

    # build-phrases --from-asl <copy of sounds/en> [--out FILE] [--listen WAV]:
    # builds an announcement phrase bank on this machine from the AllStarLink
    # sound files of your own ASL3 node (docs/announcements.md). The bank
    # goes to target/phrases-asl.bin by default; never commit it.
    build-phrases.exec = ''
      python "${root}/firmware/tools/build_phrases.py" "$@"
    '';

    # flash-phrases <bank file> | --erase | --where [--port P] [--dry-run]:
    # writes an announcement phrase bank into the board's `phrases` partition
    # (checked first: magic, version, CRC, size), or erases it so the node
    # falls back to tones and CW. Touches nothing else on the board.
    flash-phrases.exec = ''
      python "${root}/firmware/tools/flash_phrases.py" "$@"
    '';

    # provision [--secrets PATH] [--port P]: writes the board's config (Wi-Fi,
    # node number, node password, test client) into its NVS partition without
    # rebuilding or touching the app.
    provision.exec = ''
      python "${root}/firmware/tools/provision.py" "$@"
    '';

    # harden [plan|keys|build|simulate|apply|upgrade|check-build] [--mode M]
    # [--secure-boot]: opt-in flash encryption and encrypted settings, and
    # optionally Secure Boot v2. Reports only (a dry
    # run) unless `apply --execute` or `upgrade --execute`, which ask for a
    # typed confirmation before they burn eFuses. See docs/security.md,
    # "Hardening".
    harden.exec = ''
      python "${root}/firmware/tools/harden.py" "$@"
    '';

    # nodectl <command>: controls a node over the network through its web UI
    # (docs/agent-control.md). Plain Python, so it also runs without devenv.
    nodectl.exec = ''
      python "${root}/firmware/tools/nodectl.py" "$@"
    '';

    # monitor [--port P] [--seconds N] [--log FILE] [--reset]. Shows the
    # board's output without restarting it; --reset restarts it through
    # espflash first. Ctrl+C quits. Not espflash monitor: on macOS it
    # restarts the ESP32-S3 into download mode.
    monitor.exec = ''
      python "${root}/firmware/tools/monitor.py" "$@"
    '';
  };

  # `devenv test`: what every change must pass on the host.
  enterTest = ''
    check
    tests
  '';

  enterShell = ''
    # An ESP-IDF from elsewhere (an old IDF_PATH or export.sh) would override
    # the one embuild pins, so drop it.
    unset IDF_PATH IDF_TOOLS_PATH IDF_PYTHON_ENV_PATH
    # LIBCLANG_PATH for the Xtensa clang that espup installed (bindgen).
    if [ -f "${root}/.devenv/export-esp.sh" ]; then
      . "${root}/.devenv/export-esp.sh"
    fi
    ${lib.optionalString pkgs.stdenv.isLinux ''
      # espup's prebuilt Xtensa clang is a generic Linux binary: bindgen
      # loads its libclang.so, which needs libstdc++ and friends from
      # outside the Nix store's default search path.
      export LD_LIBRARY_PATH="${lib.makeLibraryPath [ pkgs.stdenv.cc.cc.lib pkgs.zlib pkgs.libxml2 ]}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    ''}

    echo "Asterism development environment"
    echo ""
    echo "  check            fmt + clippy -D warnings (host), fmt (firmware, fuzz)"
    echo "  check-firmware   clippy -D warnings for firmware/ (needs esp-setup)"
    echo "  tests            cargo test --workspace   (devenv test runs check + tests)"
    echo "  conformance      pytest in conformance/"
    echo "  visqol-setup     install the speech scorer for AUD-01 (once)"
    echo "  conformance-suite  every DUT scenario vs asterism-host + the ASL3 VM"
    echo "  fuzz             run a fuzz target: parse_frame (default), parse_ies, dns_wire, portmap_wire, mesh_wire or all"
    echo "  deny             cargo deny (advisories, licences, sources) on all three workspaces"
    echo "  esp-setup        install the Xtensa Rust toolchain (once)"
    echo "  build-firmware   build a board's firmware: e290 (default), generic, nanit or magtag"
    echo "  flash            build, flash and provision a board: e290 (default), generic, nanit or magtag"
    echo "  provision        write Wi-Fi and node settings to the board's NVS"
    echo "  build-phrases    build a phrase bank from your ASL3 node's sound files"
    echo "  flash-phrases    write (or --erase) the announcement phrase bank on the board"
    echo "  monitor          show the board's serial output, no restart (--reset: restart first)"
    echo "  nodectl          control a node over the network: status, monitor, unlink, settings"
    echo "  harden           opt-in flash encryption, encrypted settings, Secure Boot (dry run unless told)"
    echo ""
    if ! rustup toolchain list 2>/dev/null | grep -q '^esp'; then
      echo "Firmware: run esp-setup once to install the Xtensa toolchain."
    fi
  '';
}
