{ pkgs, lib, config, ... }:

let
  root = config.env.DEVENV_ROOT;
  # Boards that have a firmware crate: e290 (firmware/asterism-e290),
  # generic (firmware/asterism-esp32s3-generic, the release build) and nanit
  # (firmware/asterism-nanit).
  defaultBoard = "e290";
  # Sets $crate from $board.
  boardCrate = ''
    case "$board" in
      generic) crate=asterism-esp32s3-generic ;;
      *) crate="asterism-$board" ;;
    esac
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
    ldproxy
    cargo-fuzz
    cargo-deny
    # pytest for conformance/ (see its pyproject.toml), pyserial for the
    # serial monitor.
    (python312.withPackages (ps: [ ps.pytest ps.pytest-asyncio ps.pyserial ]))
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
      espup install --targets esp32s3 --std --toolchain-version 1.97.0.0 \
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
      cargo clippy --workspace -- -D warnings
      cargo clippy -p asterism-e290 --features display -- -D warnings
      echo "✓ firmware clippy passed"
    '';

    # Named `tests`, not `test`: the shell's `test` builtin would always win.
    tests.exec = ''
      cd "${root}" && cargo test --workspace "$@"
    '';

    conformance.exec = ''
      cd "${root}/conformance" && python -m pytest "$@"
    '';

    # conformance-suite [links|registration|md5|none ...] [-- pytest args]:
    # every DUT scenario against a fresh asterism-host, the running ASL3
    # reference VM (reference/asl3/up) and the local registration mock;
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
      cargo build --release -p "$crate" "$@"
      out=target/xtensa-esp32s3-espidf/release
      espflash save-image -S --chip esp32s3 "$out/$crate" "$out/$crate.bin" >/dev/null
      espflash partition-table -S --to-binary -o "$out/partitions.bin" partitions.csv
      espflash save-image -S --chip esp32s3 --merge --skip-padding \
        --bootloader "$out/bootloader.bin" --partition-table partitions.csv \
        "$out/$crate" "$out/$crate-merged.bin" >/dev/null
      python tools/check_image_secrets.py "$out/$crate" "$out/$crate.bin" "$out/$crate-merged.bin" "$out/bootloader.bin"
      python tools/check_image_secrets_selftest.py "$out/$crate.bin" "$out/$crate-merged.bin"
      python tools/ram_report.py "$out/$crate"
      # The merged image must end below the phrase-bank partition, so
      # flashing it never touches a bank (or leaves an erased one erased).
      python tools/flash_phrases.py --check-image "$out/$crate-merged.bin"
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
      cargo build --release -p "$crate" "''${cargo_args[@]}"
      out=target/xtensa-esp32s3-espidf/release
      # Under the port lock: refuses while `monitor` (or anything else) has
      # the port open, instead of stalling (portlock.py, #62). The app goes
      # to ota_0; otadata is erased so the bootloader boots exactly what was
      # flashed (left over from updates, it could name ota_1 or an aborted
      # image instead).
      python tools/portlock.py run --purpose flash -- espflash flash --non-interactive \
        --bootloader "$out/bootloader.bin" \
        --partition-table partitions.csv \
        --target-app-partition ota_0 --erase-parts otadata \
        "$out/$crate"
      if [ "$provision" = 1 ]; then python tools/provision.py; fi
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
    echo "  conformance-suite  every DUT scenario vs asterism-host + the ASL3 VM"
    echo "  fuzz             run a fuzz target: parse_frame (default), parse_ies, dns_wire or all"
    echo "  deny             cargo deny (advisories, licences, sources) on all three workspaces"
    echo "  esp-setup        install the Xtensa Rust toolchain (once)"
    echo "  build-firmware   build a board's firmware: e290 (default), generic or nanit"
    echo "  flash            build, flash and provision a board: e290 (default), generic or nanit"
    echo "  provision        write Wi-Fi and node settings to the board's NVS"
    echo "  build-phrases    build a phrase bank from your ASL3 node's sound files"
    echo "  flash-phrases    write (or --erase) the announcement phrase bank on the board"
    echo "  monitor          show the board's serial output, no restart (--reset: restart first)"
    echo ""
    if ! rustup toolchain list 2>/dev/null | grep -q '^esp'; then
      echo "Firmware: run esp-setup once to install the Xtensa toolchain."
    fi
  '';
}
