#!/usr/bin/env bash
# Runs as root inside the VM (pushed by reference/asl3/up). Idempotent.
# TEST-ONLY: installs ASL3 from the official apt repo, configures the private
# two-node setup by editing the files the packages installed (nothing from
# ASL3 or Asterisk is shipped in the Asterism repo), and locks outbound
# traffic to the QEMU host network only.
set -euo pipefail
STAGE=/tmp/asl3-ref
DUT_PORT="${ASL3_DUT_PORT:-4570}"
# Opt-in hardware DUT on the LAN (ASL3_DUT_ADDR on the Mac, checked there to
# be an RFC 1918 address). Empty: the DUT is on the Mac (10.0.2.2).
DUT_IP="${ASL3_DUT_IP:-}"
DUT_UDP="${ASL3_DUT_UDP:-}"
if [ -n "$DUT_IP" ]; then
  [[ "$DUT_IP" =~ ^(10|172|192)\.[0-9]+\.[0-9]+\.[0-9]+$ && "$DUT_UDP" =~ ^[0-9]+$ ]] \
    || { echo "provision: bad ASL3_DUT_IP/ASL3_DUT_UDP" >&2; exit 1; }
  DUT_HOSTPORT="$DUT_IP:$DUT_UDP"
else
  DUT_HOSTPORT="10.0.2.2:$DUT_PORT"
fi
export DEBIAN_FRONTEND=noninteractive

lockdown() {
  # Outbound after provisioning: loopback, the QEMU host 10.0.2.2 (where the
  # device under test runs) and DHCP only, plus exactly the hardware DUT's
  # address and UDP port when one is configured. No DNS (10.0.2.3 would
  # forward to the internet), so nothing can reach the public AllStarLink
  # network.
  local dut_rule=""
  if [ -n "$DUT_IP" ]; then
    dut_rule="ip daddr $DUT_IP udp dport $DUT_UDP accept"
  fi
  cat > /etc/nftables.conf <<NFT
#!/usr/sbin/nft -f
flush ruleset
table inet asl3ref {
  chain output {
    type filter hook output priority 0; policy drop;
    oif lo accept
    ct state established,related accept
    ip daddr 10.0.2.2 accept
    $dut_rule
    udp dport 67 accept
    counter comment "dropped: asl3-ref allows no outbound internet after provisioning"
  }
}
NFT
  systemctl enable --now nftables >/dev/null 2>&1 || true
  nft -f /etc/nftables.conf
}

unlock() { nft flush ruleset 2>/dev/null || true; }

# 1. Install ASL3 (first run only). Needs outbound internet for apt.
if ! dpkg -s asl3 >/dev/null 2>&1; then
  unlock
  apt-get update
  apt-get install -y nftables tcpdump wget ca-certificates
  cd /tmp
  # Repo package per https://allstarlink.github.io/install/debian/install/
  wget -q https://repo.allstarlink.org/public/asl-apt-repos.deb13_all.deb
  dpkg -i asl-apt-repos.deb13_all.deb
  apt-get update
  # Do not let the package start Asterisk with its shipped config: the shipped
  # rpt_http_registrations.conf has an ACTIVE sample line
  # "register => 1234:abcdef@register.allstarlink.org". policy-rc.d blocks
  # service starts from maintainer scripts until our config is in place.
  printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d
  chmod 755 /usr/sbin/policy-rc.d
  # asl3 only: no asl3-update-nodelist (it fetches the public node list).
  apt-get install -y asl3
  systemctl stop asterisk 2>/dev/null || true
  systemctl disable asterisk 2>/dev/null || true  # re-enabled after the safety checks
  rm -f /usr/sbin/policy-rc.d
  # Pristine copy of the packaged config, before any edit. Every run starts
  # from it, and `up` copies it to the Mac for reference.
  rm -rf /etc/asterisk-shipped
  cp -a /etc/asterisk /etc/asterisk-shipped
fi
[ -d /etc/asterisk-shipped ] || {
  echo "no pristine /etc/asterisk-shipped; rebuild with: reference/asl3/down --purge && reference/asl3/up" >&2
  exit 1
}

# 2. Configure: start from the pristine packaged files and apply our edits.
#    Snippet files ($STAGE/snippets) are entirely our own stanzas.
SHIPPED=/etc/asterisk-shipped
ETC=/etc/asterisk
fail() { echo "provision: $*" >&2; exit 1; }
from_shipped() { cp -p "$SHIPPED/$1" "$ETC/$1"; }
install_file() { # src dst-relative-to-/etc/asterisk
  mkdir -p "$(dirname "$ETC/$2")"
  sed -e "s/__DUT_HOSTPORT__/$DUT_HOSTPORT/g" -e "s/__DUT_PORT__/$DUT_PORT/g" "$1" > "$ETC/$2"
}

# rpt.conf: static node lookups only; node 1999 radioless (drop its SimpleUSB
# rxchannel so it inherits Local/pseudo from [node-main]).
awk '
  /^\[/ { sect = $0 }
  sect ~ /^\[1999\]/ && /^[[:space:]]*rxchannel[[:space:]]*=/ { print ";asl3-ref: " $0; next }
  { print }
' $SHIPPED/rpt.conf | sed -E 's/^(node_lookup_method[[:space:]]*=[[:space:]]*)dns\b/\1file/' > $ETC/rpt.conf
grep -qE '^node_lookup_method[[:space:]]*=[[:space:]]*file\b' $ETC/rpt.conf || fail "rpt.conf: node_lookup_method edit did not apply"
grep -q '^;asl3-ref: rxchannel' $ETC/rpt.conf || fail "rpt.conf: [1999] rxchannel edit did not apply"
grep -qF '#tryinclude "custom/rpt/*.conf"' $ETC/rpt.conf || fail "rpt.conf no longer includes custom/rpt/*.conf"
install_file "$STAGE/snippets/rpt-asl3ref.conf" custom/rpt/asl3ref.conf

# rpt_http_registrations.conf: comment out every register => line (the
# package ships an active sample one).
from_shipped rpt_http_registrations.conf
sed -i -E 's/^([[:space:]]*register[[:space:]]*=>)/;asl3-ref disabled: \1/' $ETC/rpt_http_registrations.conf

# modules.conf: two extra modules for the capture helpers. [modules] is the
# file's only section, so appending lands in it.
from_shipped modules.conf
[ "$(grep -c '^\[' $ETC/modules.conf)" = 1 ] || fail "modules.conf has more than one section"
cat >> $ETC/modules.conf <<'MOD'
; asl3-ref (TEST ONLY): needed by reference/asl3/capture test helpers.
load = app_senddtmf.so      ; SendDTMF (client PTT *99 / #)
load = res_clioriginate.so  ; CLI "channel originate"
MOD

# logger.conf: add a verbose log for protocol findings to [logfiles], the
# last section.
from_shipped logger.conf
[ "$(grep '^\[' $ETC/logger.conf | tail -n 1)" = "[logfiles]" ] || fail "logger.conf: [logfiles] is not the last section"
cat >> $ETC/logger.conf <<'LOG'
; asl3-ref (TEST ONLY): full verbose log for protocol findings.
asl3ref-full.log => notice,warning,error,dtmf,verbose(4)
LOG

# IAX client test user, appended to the packaged (all-comment) users file.
rel=custom/iax/iaxclient-users.conf
if [ -f "$SHIPPED/$rel" ]; then from_shipped "$rel"; else mkdir -p "$ETC/custom/iax"; : > "$ETC/$rel"; fi
cat "$STAGE/snippets/iaxclient-users.conf" >> "$ETC/$rel"

# Test-only dialplan helpers (reachable only from the local CLI).
install_file "$STAGE/snippets/extensions-asl3ref.conf" custom/extensions.conf

for f in rpt.conf rpt_http_registrations.conf modules.conf logger.conf \
    custom/rpt/asl3ref.conf custom/iax/iaxclient-users.conf custom/extensions.conf; do
  chown asterisk:asterisk "$ETC/$f" 2>/dev/null || true
  chmod 640 "$ETC/$f"
done

# Dummy interface with TEST-NET-1 192.0.2.1, used by the source-IP check
# capture (a node call that arrives from a non-loopback, non-host address).
cat > /etc/systemd/system/asl3ref-testnet.service <<'UNIT'
[Unit]
Description=asl3-ref dummy interface 192.0.2.1/32 (TEST ONLY)
Before=asterisk.service
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/sh -c 'ip link show asl3test >/dev/null 2>&1 || ip link add asl3test type dummy; ip addr replace 192.0.2.1/32 dev asl3test; ip link set asl3test up'
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now asl3ref-testnet.service >/dev/null 2>&1

# 3. No outbound internet from here on.
lockdown

# 4. Safety assertions: refuse to start Asterisk with registration or statpost.
if grep -rEn '^[[:space:]]*(register[[:space:]]*=>|statpost_url[[:space:]]*=)' \
    /etc/asterisk/iax.conf /etc/asterisk/rpt.conf /etc/asterisk/rpt_http_registrations.conf \
    /etc/asterisk/custom 2>/dev/null; then
  echo "SAFETY: registration or statpost is configured; not starting Asterisk" >&2
  systemctl stop asterisk || true
  exit 1
fi
grep -q '^node_lookup_method = file' /etc/asterisk/rpt.conf \
  || { echo "SAFETY: node_lookup_method is not file" >&2; systemctl stop asterisk || true; exit 1; }

systemctl enable asterisk >/dev/null 2>&1 || true
systemctl restart asterisk
for _ in $(seq 1 30); do
  asterisk -rx 'core show version' >/dev/null 2>&1 && break
  sleep 1
done
# app_rpt starts its nodes a few seconds after Asterisk answers the CLI.
for _ in $(seq 1 30); do
  asterisk -rx 'rpt localnodes' 2>/dev/null | grep -q '^1998' && break
  sleep 1
done
asterisk -rx 'rpt localnodes' | grep -q '^1998' || { echo "app_rpt nodes did not start" >&2; exit 1; }
asterisk -rx 'core show version'
