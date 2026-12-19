# ASL3 reference peer (TEST ONLY)

A real AllStarLink 3 node for Asterism interoperability tests: Debian 13
(trixie) in QEMU, running the official ASL3 apt packages, for the host's own
architecture (arm64 with HVF on an Apple Silicon Mac, amd64 with KVM on a
Linux PC or CI runner; see "Hosts and accelerators"). It hosts two radioless
app_rpt nodes in one Asterisk, so it can link to itself, take IAX client
calls, and link out to an Asterism device under test (DUT) running on the
host. Testing only against the harness's own scripted
peer would be circular, so this real ASL3 node is the ground truth for
AllStarLink behaviour.

It is private and isolated. It never registers, never posts status to the
stats service and never talks to the public AllStarLink network (see
"Safety" below).

## Notice: no ASL3 or Asterisk files are redistributed here

The VM's configuration is made inside the guest from the files the official
`asl3` packages install (`asl3-asterisk-config` and its dependencies), by
targeted edits in `guest/provision.sh` plus small snippets in `snippets/`
that this project wrote. No ASL3 or Asterisk configuration file, modified or
not, is kept in this repository: those files derive from the Asterisk sample
configs (GPLv2) and are not ours to relicense under BSD-3-Clause. For local
reference, `up` copies the unmodified packaged files out of the VM to
`.cache/shipped-config/`, which is git-ignored.

## Quick start

All scripts run from the repo root and need nothing but Nix (they re-exec
themselves under `nix shell nixpkgs#qemu nixpkgs#cdrtools nixpkgs#wireshark-cli`
when qemu, mkisofs or tshark are not on PATH; devenv can provide them instead).

```sh
reference/asl3/up          # first run ~2 min: download + verify image, boot, install ASL3, configure
reference/asl3/status      # VM state, Asterisk version, rpt nodes, IAX2 peers/channels
reference/asl3/versions    # installed asl3*/dahdi* packages; --check compares with verified-versions.txt
reference/asl3/ssh sudo asterisk -rx 'rpt nodes 1998'   # run any command in the VM
reference/asl3/ssh         # interactive shell
reference/asl3/capture all # re-record the captures in conformance/captures/asl3/
reference/asl3/capture adpcm   # ADPCM on the wire and ASL3 codec vectors (not part of `all`)
reference/asl3/capture gsm     # GSM likewise, plus a wire-against-codec check (not part of `all`)
reference/asl3/capture statpost  # node 1998's statpost reports to a local receiver on the host (not part of `all`)
reference/asl3/down        # power off (disk kept; next `up` takes ~20 s)
reference/asl3/down --purge   # also delete the VM disk, EFI vars and cloud-init seed
```

`up` is idempotent: run it again at any time to re-apply the configuration
(always starting from the pristine packaged files) and restart Asterisk. It downloads
`debian-13-generic-<arch>.qcow2` (`arm64` or `amd64`) from
`cloud.debian.org/images/cloud/trixie/latest/` once and checks it against
Debian's published `SHA512SUMS` before use (again whenever `SHA512SUMS` is
newer than the last check). (Debian does not publish a
signature for that `SHA512SUMS` file, so the checksum is fetched over HTTPS
only.)

The ASL3 packages are not pinned: the first `up` installs whatever
`repo.allstarlink.org` serves that day. `versions` prints what the VM has,
and `versions --check` compares it with `verified-versions.txt`, the
versions the conformance suite last passed against. CI records both in
every `links` run, and the weekly run fails on a difference (see
[Continuous integration](../../docs/development.md#continuous-integration)).

## Ports and addresses

| What | Where | Variable (default) |
|---|---|---|
| Asterisk IAX2 (both nodes) | host `udp 127.0.0.1:4569` -> VM `udp 4569` | `ASL3_IAX_PORT` (4569) |
| SSH for the scripts | host `tcp 127.0.0.1:2222` -> VM `tcp 22` (key auth, key in `.cache/`) | `ASL3_SSH_PORT` (2222) |
| Asterism DUT, node 1997 | the DUT listens on the host on `udp :4570`; the VM reaches it as `10.0.2.2:4570` | `ASL3_DUT_PORT` (4570) |
| Hardware DUT on the LAN (opt-in) | node 1997 at that address instead of the host; see below | `ASL3_DUT_ADDR` (unset) |
| VM memory / CPUs | | `ASL3_MEM` (2048), `ASL3_CPUS` (2) |
| Image, disk, SSH key, logs | | `ASL3_CACHE` (`reference/asl3/.cache`) |
| Guest architecture | | `ASL3_ARCH` (the host's: `arm64` or `amd64`) |
| Accelerator | | `ASL3_ACCEL` (picked automatically: `hvf`, `kvm`, else `tcg`) |
| Seconds to wait for SSH after boot | | `ASL3_BOOT_TIMEOUT` (360; 1800 under TCG) |

A second, independent VM can run next to the default one: give it its own
`ASL3_CACHE`, `ASL3_IAX_PORT`, `ASL3_SSH_PORT` and `ASL3_DUT_PORT`, and pass the
same variables to every script (`ssh`, `status`, `down`, and the conformance
runs, which call `ssh`). For example
`ASL3_CACHE=/tmp/asl3b ASL3_IAX_PORT=4669 ASL3_SSH_PORT=2322 ASL3_DUT_PORT=4670`.

Host forwards bind 127.0.0.1 only. A DUT on the host that calls the VM sends to
`127.0.0.1:4569`; inside the VM it appears as `10.0.2.2`, which is the address
[nodes] gives node 1997, so ASL3 links both ways work. Changing
`ASL3_IAX_PORT`/`ASL3_SSH_PORT` needs a VM restart (`down` then `up`);
`ASL3_DUT_PORT` only needs `up` (it rewrites `custom/rpt/asl3ref.conf`).

### A hardware DUT on the LAN (`ASL3_DUT_ADDR`)

To link the VM with a board on your LAN, run
`reference/asl3/down`, then `ASL3_DUT_ADDR=<board's IPv4>:<port> reference/asl3/up`.
Only an RFC 1918 address is accepted. Then:

- `[nodes]` gives 1997 that address instead of `10.0.2.2:$ASL3_DUT_PORT`;
- the guest firewall additionally lets out exactly that address and UDP
  port (nothing else on the LAN or the internet);
- the VM's IAX2 port is forwarded on the host's LAN address **instead of**
  `127.0.0.1` (QEMU sends the guest's own datagrams from port 4569 out through
  that forward's socket, so a loopback forward could not reach the board).
  Anything on your LAN can reach the VM's IAX2 port while this is set. Local
  scenarios that expect `127.0.0.1:4569` do not work in this mode.

The VM's calls reach the board from the host's LAN address and port 4569, so
give the board the static node table entry `1998=<host's LAN address>:4569`
(`up` prints it). The board must be provisioned as node 1997 and should stay
unregistered (no node password): the VM's node numbers are private. The full
procedure is in
[docs/platforms/heltec-e290.md](../../docs/platforms/heltec-e290.md#manual-check-an-asl3-node-linking-in).
When done, `down` and `up` without `ASL3_DUT_ADDR` to go back to the
host-only setup (`up` refuses to re-provision a running VM whose forwards
differ, and says so).

## Node numbers (all private, 1000-1999 range)

| Node | What | [nodes] entry |
|---|---|---|
| 1998 | ASL3 hub node (rxchannel `Local/pseudo`, no radio) | `radio@127.0.0.1/1998,NONE` |
| 1999 | ASL3 hub node (rxchannel `Local/pseudo`, no radio) | `radio@127.0.0.1/1999,NONE` |
| 1997 | Asterism DUT on the host (or the hardware DUT, with `ASL3_DUT_ADDR`) | `radio@10.0.2.2:4570/1997,NONE` |
| 1996 | fixture for the source-IP test (TEST-NET-1 dummy interface in the VM) | `radio@192.0.2.1/1996,NONE` |

Useful commands (in `reference/asl3/ssh sudo asterisk -rx '...'`):

- `rpt fun 1998 *31997`: node 1998 links to the DUT (transceive); `*21997`
  monitor-only; `*11997` disconnect.
- `rpt fun 1998 *31999`: link the two ASL3 nodes to each other.
- `rpt playback 1998 rpt/goodafternoon`: send audio from 1998 to its links
  (they see voice, then an UNKEY control).
- `rpt sendtext 1998 1997 hello`, `rpt sendall 1998 hello`: TEXT frames.
- `rpt nodes 1998`, `rpt lstats 1998`, `iax2 show channels`.

## Test IAX client credentials

| Field | Value |
|---|---|
| Server | `127.0.0.1:4569` (from the host) |
| Username | `asterism-test` |
| Secret (MD5 auth) | `asterism-test-only-secret-0001` |
| Number to dial | `1998` or `1999` |
| Caller ID ASL3 assigns | `"ASTTEST" <0>` |

These are made up, public in this repo and valid only inside this VM. Never
reuse them anywhere. The user is defined in `snippets/iaxclient-users.conf`
(appended to the packaged `custom/iax/iaxclient-users.conf`) from ASL3's stock
`[iaxclient]` template (`auth = md5`, context `iax-client`). That context rings for 10 s,
answers, plays "connected to node ...", then runs `Rpt(<node>,P,<name>-P)`
(phone mode: `*99` keys, `#` unkeys).

## Layout

| Path | What |
|---|---|
| `up`, `down`, `ssh`, `status`, `capture` | scripts (bash) |
| `fetch-shipped-config` | copies the unmodified packaged config from the VM to `.cache/shipped-config/` (`up` runs it) |
| `lib.sh` | shared settings, ports, nix fallback |
| `guest/user-data.in` | cloud-init: only creates user `asl` with the generated SSH key |
| `guest/provision.sh` | runs in the VM as root: installs ASL3, keeps a pristine copy of `/etc/asterisk` in `/etc/asterisk-shipped`, applies our edits and snippets, firewall, safety checks |
| `snippets/` | stanzas this project wrote, installed into `/etc/asterisk/custom/` |
| `adpcm-vectors.py` | runs in the VM (`capture adpcm` pipes it over SSH): ADPCM known-answer vectors from ASL3's own codec through `file convert` |
| `gsm-vectors.py` | runs in the VM (`capture gsm` pipes it over SSH): GSM known-answer vectors from the libgsm ASL3's codec_gsm links, called directly and through `file convert` (which must agree) |
| `FINDINGS.md` | protocol facts observed in the captures |
| `.cache/` | VM image, overlay disk, SSH key, logs, `shipped-config/` (git-ignored) |

What provisioning changes, starting each time from the pristine packaged files:

| File in `/etc/asterisk` | Change |
|---|---|
| `rpt.conf` | `node_lookup_method` set to `file`; node 1999's `rxchannel = SimpleUSB/1999` commented out, so it inherits `Local/pseudo` (no radio) from `[node-main]` |
| `custom/rpt/asl3ref.conf` | ours (`snippets/rpt-asl3ref.conf`, pulled in by rpt.conf's `#tryinclude "custom/rpt/*.conf"`): [nodes] entries for 1998, 1997 (the DUT) and 1996, and node `[1998](node-main)` |
| `rpt_http_registrations.conf` | every `register =>` line commented out |
| `modules.conf` | `app_senddtmf` and `res_clioriginate` loaded, for the capture helpers |
| `logger.conf` | a verbose log, `asl3ref-full.log` |
| `custom/iax/iaxclient-users.conf` | the test client user appended (`snippets/iaxclient-users.conf`) |
| `custom/extensions.conf` | ours (`snippets/extensions-asl3ref.conf`): test-only `[asl3ref-test]` context, reachable only from the local CLI |

`provision.sh` checks that each edit applied and stops if the packaged files
have changed shape.

`capture statpost` changes the running VM for a while too: it adds
`statpost_url` to node 1998's stanza in `custom/rpt/asl3ref.conf` (marked
`;asl3ref-statpost`), restarts Asterisk, and when done removes the line and
restarts it again. Its receiver
(`conformance/asterism_conformance/statpost_receiver.py`) runs on the host
on `127.0.0.1:$ASL3_STATPOST_PORT` (default 4680); `ASL3_STATPOST_TIME`
sets `statpost_time` (unset: ASL3's 60 s). See
[the capture's README](../../conformance/captures/asl3/README.md).

Two things change the running VM for a while and put it back afterwards
(`up` also undoes both, since it starts again from the packaged files):
`capture adpcm` and `capture gsm`, and conformance scenarios COD-01 and
COD-02, limit iax.conf to one codec (ADPCM or GSM) by commenting out every
other active `allow = ulaw`, `allow = adpcm` and `allow = gsm` line (marked
`;adpcm-only` or `;gsm-only`) and run `iax2 reload`; the `asl3` fixture
restores any such line before every scenario. The captures also add a
runtime-only `adpcmtone` or `gsmtone` extension to `[iax-client]` (removed
afterwards; lost on any restart) and load `res_convert` for `file convert`. Captures and scenarios write test tones
(`asl3ref-tone1k.sln`, `asl3ref-twotone.sln`) to the VM's sounds directory. `reference/asl3/ssh sudo diff -r /etc/asterisk-shipped
/etc/asterisk` shows every change.

## Safety

- **No registration.** The packaged `rpt_http_registrations.conf` contains an
  active sample `register =>` line for the public registration server;
  provisioning comments out every `register =>` line, and iax.conf has none. `provision.sh` refuses to
  start Asterisk if any `register =>` or `statpost_url` line appears.
- **No public node lookups.** `node_lookup_method = file`; only the static
  [nodes] table is used. `asl3-update-nodelist` is not installed.
- **No statpost to the stats service**, no node password (`savenode.conf`
  stays `ENABLE=0`). Only `capture statpost` sets `statpost_url`, at run
  time and only to `http://10.0.2.2:<port>/uhandler`, a receiver on the
  host: before it restarts Asterisk the VM checks that every active
  `statpost_url` points at `http://10.0.2.2:<port>/` and stops otherwise, the
  firewall below drops anything else, and the line is removed afterwards (and
  by any `up`, which keeps refusing to start Asterisk with one).
- **No outbound internet after provisioning.** nftables in the VM drops all
  output except loopback, the QEMU host `10.0.2.2` (where the DUT runs) and
  DHCP, plus exactly one LAN address and UDP port when `ASL3_DUT_ADDR` is
  set. DNS is blocked too. Internet is used only by apt during the first
  `up`, and Asterisk is not allowed to start (policy-rc.d) until our config is
  in place.
- **Private node numbers only** (1996-1999). Do not add public node numbers or
  connect these nodes to anyone else's node.
- QEMU user-mode networking; host forwards bind 127.0.0.1 only (with
  `ASL3_DUT_ADDR`, the IAX2 forward binds the host's LAN address instead).

## Hosts and accelerators

`up` boots the Debian *generic* (not genericcloud) cloud image for the host's
architecture and picks the accelerator itself:

| Host | Guest | Machine and firmware | Accelerator | Verified |
|---|---|---|---|---|
| macOS, Apple Silicon | `debian-13-generic-arm64.qcow2` | `virt`, QEMU's bundled EDK II (`edk2-aarch64-code.fd`, UEFI) | HVF (`kern.hv_support` = 1) | Yes |
| Linux, x86_64 | `debian-13-generic-amd64.qcow2` | `q35`, QEMU's default SeaBIOS (the image boots from BIOS or UEFI) | KVM (`/dev/kvm` readable and writable) | Yes, in CI (`ubuntu-latest`); first `up` about 80 s |
| Linux, aarch64 | `debian-13-generic-arm64.qcow2` | `virt`, EDK II | KVM | No |
| Anything else, or no usable hypervisor | as above | as above | TCG (full emulation) | amd64 guest on an Apple Silicon Mac (`ASL3_ARCH=amd64`) |

Without HVF or KVM, `up` prints a warning and falls back to TCG with a longer
boot timeout. It is slower and audio timing in the link scenarios is not
guaranteed to hold; on an Apple Silicon Mac, an amd64 guest under TCG took
3.6 minutes for a first `up` (1.8 with HVF for arm64) and passed one full
`conformance-suite` run, but that is not checked regularly. `ASL3_ARCH=amd64` on an Apple Silicon Mac (or
`ASL3_ACCEL=tcg`) forces this path. A cache directory holds one VM disk for
one architecture; `up` refuses to reuse a disk made for the other one.

The ASL3 apt packages are published for amd64 and arm64 (Debian 12 and 13),
per the [ASL3 install guide](https://allstarlink.github.io/install/debian/install/).

On a GitHub-hosted Linux runner, `/dev/kvm` exists but only root may open it;
the CI job adds GitHub's documented udev rule first
(`KERNEL=="kvm", GROUP="kvm", MODE="0666", OPTIONS+="static_node=kvm"`).

## Requirements and notes

- Nix (devenv provides QEMU, `mkisofs` and tshark), `ssh`, `curl`.
- No DAHDI is needed: the stock `node-main` template already uses
  `rxchannel = Local/pseudo` ("No radio (hub)") and `res_timing_timerfd`;
  `dahdi-linux` userspace is installed as a dependency but no kernel module
  is built or loaded.
