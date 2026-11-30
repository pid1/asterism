# shellcheck shell=bash
# Shared settings for the ASL3 reference peer scripts. Sourced, not run.
# TEST-ONLY reference peer. See README.md for the safety rules.

set -euo pipefail

ASL3_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE="$ASL3_DIR/.cache"
mkdir -p "$CACHE"

# Host-side ports (all bound to 127.0.0.1 only).
ASL3_IAX_PORT="${ASL3_IAX_PORT:-4569}"   # host UDP -> VM UDP 4569 (Asterisk IAX2)
ASL3_SSH_PORT="${ASL3_SSH_PORT:-2222}"   # host TCP -> VM TCP 22 (scripts only)
# Port the device under test (private node 1997) listens on, on the Mac.
# The VM reaches it as 10.0.2.2:$ASL3_DUT_PORT through QEMU user networking.
ASL3_DUT_PORT="${ASL3_DUT_PORT:-4570}"
ASL3_MEM="${ASL3_MEM:-2048}"
ASL3_CPUS="${ASL3_CPUS:-2}"

DEBIAN_BASE="https://cloud.debian.org/images/cloud/trixie/latest"
DEBIAN_IMAGE="debian-13-generic-arm64.qcow2"

PIDFILE="$CACHE/qemu.pid"
OVERLAY="$CACHE/asl3-overlay.qcow2"
SEED="$CACHE/seed.iso"
VARS="$CACHE/efi-vars.fd"
KEY="$CACHE/id_ed25519"
CONSOLE="$CACHE/console.log"

NIX="${NIX:-/nix/var/nix/profiles/default/bin/nix}"

# Re-exec the calling script inside a nix shell when qemu/mkisofs/tshark are
# missing from PATH (devenv will normally provide them).
need_tools() {
  if command -v qemu-system-aarch64 >/dev/null 2>&1 && command -v mkisofs >/dev/null 2>&1; then
    return 0
  fi
  if [ -n "${ASL3_IN_NIX:-}" ]; then
    echo "qemu-system-aarch64 / mkisofs still missing inside nix shell" >&2
    exit 1
  fi
  export ASL3_IN_NIX=1
  exec "$NIX" --extra-experimental-features 'nix-command flakes' shell \
    nixpkgs#qemu nixpkgs#cdrtools nixpkgs#wireshark-cli -c "$0" "$@"
}

is_running() {
  [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null
}

SSH_OPTS=(-i "$KEY" -p "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5
  -o BatchMode=yes)

vm_ssh() { ssh "${SSH_OPTS[@]}" asl@127.0.0.1 "$@"; }
vm_scp_to() { scp -q -i "$KEY" -P "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no \
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "$1" "asl@127.0.0.1:$2"; }
vm_scp_from() { scp -q -i "$KEY" -P "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no \
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "asl@127.0.0.1:$1" "$2"; }
