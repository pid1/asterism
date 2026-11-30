# shellcheck shell=bash
# Shared settings for the ASL3 reference peer scripts. Sourced, not run.
# TEST-ONLY reference peer. See README.md for the safety rules.

set -euo pipefail

ASL3_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Image, disk, key, logs. Set ASL3_CACHE to run a second, independent VM
# (with its own ASL3_IAX_PORT/ASL3_SSH_PORT) next to the default one.
CACHE="${ASL3_CACHE:-$ASL3_DIR/.cache}"
mkdir -p "$CACHE"
CACHE="$(cd "$CACHE" && pwd)"

# Host-side ports (all bound to 127.0.0.1 only).
ASL3_IAX_PORT="${ASL3_IAX_PORT:-4569}"   # host UDP -> VM UDP 4569 (Asterisk IAX2)
ASL3_SSH_PORT="${ASL3_SSH_PORT:-2222}"   # host TCP -> VM TCP 22 (scripts only)
# Port the device under test (private node 1997) listens on, on the host.
# The VM reaches it as 10.0.2.2:$ASL3_DUT_PORT through QEMU user networking.
ASL3_DUT_PORT="${ASL3_DUT_PORT:-4570}"
# Opt-in: a hardware DUT on the LAN, as <private IPv4>:<port>. Unset (the
# default): the DUT is on the host and the VM can reach nothing but the host.
# Set: [nodes] 1997 points at that address, the guest firewall lets out
# exactly that address and UDP port, and the VM's IAX2 port is also
# forwarded on the host's LAN address so the DUT can link to 1998/1999.
# Changing it needs `down` then `up`.
ASL3_DUT_ADDR="${ASL3_DUT_ADDR:-}"
ASL3_MEM="${ASL3_MEM:-2048}"
ASL3_CPUS="${ASL3_CPUS:-2}"

# Guest architecture: the host's own by default, so the VM can be
# hardware-accelerated. ASL3_ARCH=amd64|arm64 overrides it (a foreign
# architecture runs under TCG, emulated and slow).
host_arch() {
  case "$(uname -m)" in
    arm64 | aarch64) echo arm64 ;;
    x86_64 | amd64) echo amd64 ;;
    *) echo "unsupported host architecture: $(uname -m)" >&2; return 1 ;;
  esac
}
HOST_ARCH="$(host_arch)"
ASL3_ARCH="${ASL3_ARCH:-$HOST_ARCH}"
case "$ASL3_ARCH" in
  arm64) QEMU_BIN=qemu-system-aarch64 ;;
  amd64) QEMU_BIN=qemu-system-x86_64 ;;
  *) echo "ASL3_ARCH must be amd64 or arm64, not '$ASL3_ARCH'" >&2; exit 1 ;;
esac

DEBIAN_BASE="https://cloud.debian.org/images/cloud/trixie/latest"
DEBIAN_IMAGE="debian-13-generic-$ASL3_ARCH.qcow2"

PIDFILE="$CACHE/qemu.pid"
OVERLAY="$CACHE/asl3-overlay.qcow2"
ARCHFILE="$CACHE/guest-arch"   # which architecture OVERLAY was made for
SEED="$CACHE/seed.iso"
VARS="$CACHE/efi-vars.fd"      # arm64 only (UEFI variables)
KEY="$CACHE/id_ed25519"
CONSOLE="$CACHE/console.log"

NIX="${NIX:-/nix/var/nix/profiles/default/bin/nix}"

# Accelerator: ASL3_ACCEL=hvf|kvm|tcg overrides. Otherwise HVF on macOS and
# KVM on Linux when the guest matches the host architecture and the
# hypervisor is usable; TCG (full emulation) as a loud last resort.
pick_accel() {
  if [ -n "${ASL3_ACCEL:-}" ]; then echo "$ASL3_ACCEL"; return; fi
  if [ "$ASL3_ARCH" = "$HOST_ARCH" ]; then
    case "$(uname -s)" in
      Darwin)
        if [ "$(sysctl -n kern.hv_support 2>/dev/null || echo 0)" = 1 ]; then echo hvf; return; fi ;;
      Linux)
        if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then echo kvm; return; fi ;;
    esac
  fi
  echo tcg
}

# Re-exec the calling script inside a nix shell when qemu/mkisofs are
# missing from PATH (devenv will normally provide them).
need_tools() {
  if command -v "$QEMU_BIN" >/dev/null 2>&1 && command -v mkisofs >/dev/null 2>&1; then
    return 0
  fi
  if [ -n "${ASL3_IN_NIX:-}" ]; then
    echo "$QEMU_BIN / mkisofs still missing inside nix shell" >&2
    exit 1
  fi
  export ASL3_IN_NIX=1
  exec "$NIX" --extra-experimental-features 'nix-command flakes' shell \
    nixpkgs#qemu nixpkgs#cdrtools nixpkgs#wireshark-cli -c "$0" "$@"
}

# Checks ASL3_DUT_ADDR (when set) and sets DUT_IP, DUT_UDP and MAC_LAN_IP
# (the host's own address on the route to the DUT). Exits on a bad value: only
# an RFC 1918 IPv4 address with a port is accepted, so the VM can never be
# pointed at the internet.
check_dut_addr() {
  DUT_IP=""; DUT_UDP=""; MAC_LAN_IP=""
  [ -n "$ASL3_DUT_ADDR" ] || return 0
  local out
  out="$(python3 -I - "$ASL3_DUT_ADDR" <<'PY'
import ipaddress, socket, sys
v = sys.argv[1]
ip, sep, port = v.rpartition(":")
try:
    a = ipaddress.IPv4Address(ip)
except ValueError:
    sys.exit("ASL3_DUT_ADDR must be <IPv4>:<port>")
if not sep or not port.isdigit() or not 1 <= int(port) <= 65535:
    sys.exit("ASL3_DUT_ADDR must be <IPv4>:<port>")
if not (a.is_private and not a.is_loopback and not a.is_link_local
        and any(a in ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))):
    sys.exit("ASL3_DUT_ADDR must be an RFC 1918 (LAN) address")
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.connect((ip, int(port)))  # UDP connect: picks the route, sends nothing
print(ip, port, s.getsockname()[0])
PY
)" || exit 1
  read -r DUT_IP DUT_UDP MAC_LAN_IP <<<"$out"
}

is_running() {
  [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null
}

# sha512 check of "<sum>  <file>" lines on stdin (GNU coreutils or Perl shasum).
sha512_check() {
  if command -v sha512sum >/dev/null 2>&1; then sha512sum -c -; else shasum -a 512 -c -; fi
}

SSH_OPTS=(-i "$KEY" -p "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5
  -o BatchMode=yes)

vm_ssh() { ssh "${SSH_OPTS[@]}" asl@127.0.0.1 "$@"; }
vm_scp_to() { scp -q -i "$KEY" -P "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no \
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "$1" "asl@127.0.0.1:$2"; }
vm_scp_from() { scp -q -i "$KEY" -P "$ASL3_SSH_PORT" -o StrictHostKeyChecking=no \
  -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "asl@127.0.0.1:$1" "$2"; }
