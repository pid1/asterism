# Heltec Vision Master E290

The reference board for Asterism's first version. Firmware crate:
`firmware/asterism-e290`.

| | |
|---|---|
| SoC | ESP32-S3R8 (dual-core Xtensa LX7, Wi-Fi, Bluetooth LE) |
| Flash | 16 MB, quad I/O |
| PSRAM | 8 MB octal, in the SoC package |
| Display | 2.9" e-ink, 296 × 128 |
| Radio | Semtech SX1262 LoRa |
| USB | USB-C to the ESP32-S3's own USB Serial/JTAG port |

## Status

| Feature | Status |
|---|---|
| Boot, USB serial console | Verified on hardware |
| 8 MB PSRAM in the heap | Verified on hardware |
| Settings from NVS, written by `provision` (no credentials in the image) | Verified on hardware |
| Wi-Fi station, power save off | Verified on hardware |
| IAX2 node: call tokens, MD5 test client, bridge, echo test leg | Verified on hardware (LAN) |
| HTTPS registration with register.allstarlink.org | Verified on hardware |
| `allstar-public` (web-transceiver style) logins with AllStarLink's token check | Verified on hardware once (a phone app from the internet, through the port forward: validated, leg up, `!NEWKEY!`) |
| Calls from the internet through a port forward | Verified once (the login above) |
| AllStarLink DNS node lookup (TXT over UDP, 32-entry TTL cache) | Verified on hardware |
| DTMF commands `*1`, `*2`, `*3`, `*70` from a client with `may_command` | Verified on hardware (`*76` in host tests only) |
| 8 legs at once (7 clients and a link) | Verified on hardware 2026-12-02 with UDP sends off the node thread: 0 ticks later than 5 ms, 0 datagrams dropped (see the memory section) |
| Announcements (`*70` status, links up, down and failed; `announce`, `announce_mode`) | Verified on hardware 2026-12-01: audience `local` (the requesting client and the node's clients hear them, a linked node hears nothing); tones and CW with no phrase bank in flash; a synthetic test bank written with `flash-phrases` plays instead. Asterism ships no voice audio; a bank built with `build-phrases` from an ASL3 node's sounds has not been played on a board yet |
| Client accounts (`[[client]]`, NVS `cl0_*` to `cl7_*`), per-client `may_command`, revocation | Verified on hardware 2026-12 through the web UI's client accounts page (below); decoding and checks also unit-tested on the host (`asterism-device-config`), CLI-03 against `asterism-host` |
| Inbound node lists (`inbound_allow`, `inbound_deny`) | **Not yet run on hardware.** Unit-tested on the host; the same `asl-node` plugin as `asterism-host` |
| Outbound node link to an ASL3 3.10.9 node, transceive and monitor | Verified on hardware |
| `link_allowlist` | Verified on hardware (a command to another node is refused without a DNS query) |
| Inbound node links from an ASL3 node (`asl-node`, source IP checked) | Verified on hardware against the ASL3 3.10.9 reference VM (transceive and monitor, audio both ways, disconnect from either side); not yet from the owner's own ASL3 node |
| Static node table (`nodes`), `dns_domain` | Verified on hardware (outbound and inbound links through a table entry; DNS under another domain) |
| Same-NAT rule (`allow_same_nat`) | Verified on hardware with the scripted peer (accepted from the LAN when on, refused when off); one router observed |
| LED heartbeat | Firmware toggles the LED every second; not yet checked by eye |
| E-ink status screen (`asterism-plugin-display-e290`, `display` feature, off by default) | Driven on hardware 2026-11-30: BUSY timing, full and partial refreshes, frames identical to the host render, deferral while keyed, no tick later than 5 ms. Seen by eye 2026-12-02: full refreshes change the glass, but the OTP's partial waveform ran (240 ms) and changed nothing. Since 2026-12-17 (issue #98) the driver loads its own partial waveform: seen by eye to update the glass cleanly with no lasting ghosting over several 30-partial cycles (about 0.5 s against 3.3 s for a full refresh), and partial refreshes are on. 2026-12-18: the web UI's QR code, scanned from the glass with a phone camera, opened the config page |
| Codecs other than μ-law (ADPCM, GSM) | On by default, offered after μ-law. GSM's CPU cost on this board is in [plugins](../plugins.md#cpu-cost-per-frame) (eight legs: 57% of the tick at 240 MHz) |
| SX1262 mesh listener (MeshCore or Meshtastic, receive only), `--features mesh` | See [Mesh messages](../mesh.md#tested) |
| LAN web UI (`webui`: status page, settings, admin password, export and import) | Verified on hardware 2026-12-01: pages served on the LAN, status polled every 2 s during the soak (figures in the memory section), browsing every page adds about 2 KiB of internal heap and a save plus two password changes about 4 KiB more; admin password hash on the SHA accelerator (20 000 iterations in 1336 ms, so new passwords use 5 000), no watchdog reset; saves refused during calls; 54 of 54 saves accepted while the panel refreshed. Plain HTTP only: **HTTPS is not offered** |
| Signed updates with rollback (`asterism-plugin-ota-esp32`), from the web UI's firmware page or `ota_url` | Verified on hardware 2026-12: a signed update uploaded from the firmware page, restarted and passed its self-test; rollback after a crashing image, including an install replaced by a second one before the restart; a second install refused while one waits for a restart; the one-shot `ota_url`; no reset with uploads arriving at the same time; a stalled upload dropped by the receive timeout after about 12 s; the check before an upload agreed with the upload in every case tried; 270.1 KiB of internal RAM at the peak of an upload with the display on (`ota` stack 6804 of 12288 B least free); a 1.8 MB upload in about 37 s, during which ticks ran up to 49 ms late (updates run only on an idle node). **Not yet run on hardware:** the automatic-update schedule and fetching a release; that `ota_url` never replaces a pending update (host tests only); the firmware page in a real browser (its requests were driven by a script); installing an update signed with the release key |
| Web UI client accounts page | Verified on hardware 2026-12 (add with a generated or typed secret, DTMF permission, revoke; changes apply at the next restart) |
| Bluetooth LE onboarding (`asterism-plugin-ble-onboard`): window on the GPIO21 button, passkey on the e-ink screen with `display`, button press without | Verified on hardware 2026-12-03 with `display` and a macOS client ([details](../ble-onboarding.md)): scan, Info without pairing, passkey pairing (a wrong passkey refused, then advertising again), no bonds kept, Status and Close, the 300 s timeout giving back all memory, a long press on an idle node (refused during a call), calls refused during a window, first-time setup on an erased board including the admin password, the admin password kept by a later `provision`, no secrets in logs. Internal RAM: static 101.6 KiB; 273.6 to 274.6 KiB at the lowest point with a window open, 264.6 KiB with none under a link and two clients (280 KiB budget). About 25 s to type the passkey (30 s pairing limit, 3.3 s refresh). **Not yet run on hardware:** a power cut during an apply, the window closing after five failed pairings, the setup page in Chrome, the build without `display` (button admission) |
| Encrypted settings, flash encryption, Secure Boot (`harden`, opt-in) | Supported by the tool (`--board e290`); not tried on an E290, verified on a [Nanit](../security.md#hardening) |

## Verified on hardware

Board: ESP32-S3 revision v0.2, Winbond flash. Firmware 0.1.0, ESP-IDF v5.5.5,
esp-idf-svc 0.54.2, Xtensa Rust 1.97.0.0, flashed and provisioned with
espflash 4.7.0 from macOS on 2026-11-30. Last octets of addresses and the node
number replaced.

### Boot, provisioning, registration

After `espflash erase-flash` and `flash e290 --no-provision`:

```
I (712) asterism_e290: config (from NVS): DeviceConfig { wifi_ssid: "unset", wifi_pass: "unset", node_number: None, node_password: "unset", iax_port: 4569, ... }
E (713) asterism_e290: config: not provisioned (no Wi-Fi settings in NVS); run `flash` or `provision`
```

After `flash e290` (which provisions):

```
I (718) asterism_e290: config (from NVS): DeviceConfig { wifi_ssid: "set", wifi_pass: "set", node_number: Some("123456"), node_password: "set", iax_port: 4570, callsign: "unset", test_client_user: Some("example-client"), test_client_secret: "set", echo_test: false }
I (803) asterism_platform_esp32::wifi: Wi-Fi: power save off (WIFI_PS_NONE)
I (6045) asterism_platform_esp32::wifi: Wi-Fi: connected, IP 192.168.x.x gateway 192.168.x.x
I (5918) asterism_platform_esp32: auth: asl-public + iaxclient (test client "example-client")
I (6049) asterism_platform_esp32::node: node 123456: UDP bound on 0.0.0.0:4570
I (5926) asterism_platform_esp32: node 123456: node thread running on core 1, priority 20, 20 ms tick, task watchdog on
I (8049) esp-x509-crt-bundle: Certificate validated
I (9085) asterism_platform_esp32::registration: registration: server reply HTTP 200, 115 bytes, layout {ipaddr:str,port:num,refresh:num,data:[str]}
I (9087) asterism_platform_esp32::registration: registration: registered node 123456; server sees 203.0.113.x:4570 refresh 179 s (next in 179 s)
```

The registration server answered with a JSON object holding `ipaddr`
(string), `port` (number), `refresh` (number, 179) and `data` (an array of
strings). A few minutes later `dig +short TXT <node>.nodes.allstarlink.org`
returned `"NN=<node>" "IP=<public IP>" "PT=4570"`, matching the
server-perceived address and port.

### Calls on the LAN

From a Mac on the same network, with a test client provisioned:

- Conformance harness (`conformance scenarios`): TOK-02, CLI-01 and
  HAR-CALL-01 pass; AUTH-00 skipped (needs a build with no auth plugin).
- aslcall (Pocket Shack's IAX stack) as an MD5 client: connects in under
  0.3 s, gets `!NEWKEY1!` and the link list.
- Echo test leg (`echo_test = "true"`): a 2 s 1 kHz tone came back 1 s
  after unkey, 105 frames, 1 kHz dominant in every 100 ms window.
- Two clients at once: a 3 s tone from one reached the other (155 frames,
  1 kHz throughout).

### Five-minute soak

Two clients for 5 minutes, one sending a 2 s 1 kHz tone every 30 s, the
other recording:

| Measure | Result |
|---|---|
| Tones received by the listener | 10 of 10 (1090 frames; 1 kHz dominant in all 210 active 100 ms windows) |
| Retransmissions, node to clients / clients to node | 0 / 0 |
| Jitter buffer, talker's leg | 999 received, 1 late, 0 lost, 11 concealed |
| 20 ms ticks | 18 000 run; 0 later than 5 ms; worst 1.7 ms late; 0 skipped |
| Internal heap low-water | 141 KiB free of 371 KiB (230 KiB used at peak) |
| PSRAM low-water | 8152 KiB free of 8192 KiB (TLS buffers live here) |

### Node link to an ASL3 node

2026-11-30, the board as one registered node and the owner's own ASL3 3.10.9
node (a radioless hub on a Raspberry Pi, statpost on) as the other, both
behind the same router; this board's number is shown as 123456, the other
node's as NNNNNN, addresses shortened. The board had
`link_allowlist` set to the other node and the LAN test client had
`test_may_command = "true"`.

```
I (106371) …: command *3999999 from leg13940 refused: node 999999 not found (not in link_allowlist)
I (110909) …: command *70 from leg13940: node 123456: Texample-P
I (120574) …: link leg3755 to node NNNNNN at 203.0.113.x:4569 role=Transceive: connecting
I (120575) …: command *3NNNNNN from leg13940: connecting NNNNNN at 203.0.113.x:4569 (leg3755)
I (120631) …: leg up leg3755 from 203.0.113.x:4569 kind=Node role=Transceive user="radio" calling="NNNNNN" name=""
I (120675) …: text leg3755 "!NEWKEY1!"
I (120677) …: text leg3755 "L "
I (125199) …: status: leg3755 203.0.113.x:4569 node link out id=NNNNNN Transceive may_command=false remote links [] …
I (125200) …: status: dns found 1 not found 0 failed 0 dropped 0; …
I (379537) …: command *1NNNNNN from leg13940: disconnecting NNNNNN
I (379974) …: leg down leg3755: hung up locally
```

- The DNS query (TXT over UDP to the DHCP resolver) and the link setup took
  about 60 ms in all; the ASL3 node's address is the shared public address,
  so the router's NAT loopback carried the link.
- The ASL3 node sent `!NEWKEY1!` and its link list (`L ` = nothing else
  linked) at once and then every 30 s; the test client received the board's
  list (`L TNNNNNN`) every 30 s. The link stayed up idle for over 2 minutes
  with no retransmissions.
- A 2 s 1 kHz tone from the test client: the board's jitter buffer took 100
  frames from the client and its datagram count rose by about 100 more than
  the idle rate, all to the link (the only other leg); the ASL3 node's
  public statistics counted one more key-up.
- `*1`: the link went down 437 ms after the command (`!!DISCONNECT!!`, then
  HANGUP about 400 ms later, acknowledged: no retransmissions followed), and
  the ASL3 node's link list on stats.allstarlink.org was empty at its next
  update. `*2` (monitor only) came up the same way.
- The ASL3 node's own log showed no warnings for any of this.

### Inbound node link from ASL3 (reference VM) and the static node table

2026-11-30, this firmware with the ASL3 reference VM (`reference/asl3`,
ASL3 3.10.9) on a Mac on the same LAN, started with
`ASL3_DUT_ADDR=<board's LAN address>:4570 reference/asl3/up` (see
[Manual check: an ASL3 node linking in](#manual-check-an-asl3-node-linking-in)).
The board was provisioned for the test as the VM's private node 1997,
**unregistered** (no `node_password`, so nothing was registered with the
AllStarLink service), with `link_allowlist = "1998"` and
`nodes = "1998=<Mac's LAN address>:4569"`. The VM's traffic reaches the LAN
from the Mac's address (QEMU user networking), so that table entry is also
what the source check compares against. Addresses shortened:

```
I (738) asterism_e290: config (from NVS): DeviceConfig { ..., node_number: Some("1997"), node_password: "unset", iax_port: 4570, ..., link_allowlist: Some(["1998"]), echo_test: false, nodes: ["1998"], dns_domain: None, allow_same_nat: true }
I (4932) …: links: static node table (1 entry: 1998) first, then DNS under nodes.allstarlink.org; link_allowlist 1998 (outbound and inbound)
I (4933) …: auth: asl-public + asl-node (radio, source IP checked, only from 1998, same-NAT rule on) + iaxclient (test client "example-client", DTMF commands allowed)
W (4937) …: registration: no node_password in NVS; node 1997 runs UNREGISTERED (reachable on the LAN only). Add it with `provision`.
I (308439) …: leg up leg21897 from 192.168.x.x:4569 kind=Node role=Transceive user="radio" calling="1998" name=""
I (308489) …: text leg21897 "!NEWKEY1!"
I (308492) …: text leg21897 "T 1998 COMPLETE"
I (308494) …: text leg21897 "L "
I (308496) …: text leg21897 "T 1998 CONNECTED,1998,1997"
I (359026) …: leg up leg4531 from 192.168.x.x:55882 kind=Client role=Transceive user="example-client" calling="0" name="HWTEST"
I (364951) …: status: leg21897 192.168.x.x:4569 node link in id=1998 Transceive may_command=false remote links [] rx_keyed=true tx_keyed=false jitter received 213 late 0 lost 0 concealed 0 depth 2
I (376303) …: command *70 from leg4531: node 1997: T1998,THWTEST-P
I (380304) …: text leg21897 "!!DISCONNECT!!"
I (380709) …: leg down leg21897: peer hung up (jitter <=1 s before: received 786 late 0 lost 0 concealed 1; node tx retransmits so far 0)
I (385620) …: command *31998 from leg4531: connecting 1998 at 192.168.x.x:4569 (leg13913)
I (385641) …: leg up leg13913 from 192.168.x.x:4569 kind=Node role=Transceive user="radio" calling="1998" name=""
I (406242) …: command *11998 from leg4531: disconnecting 1998
I (406660) …: leg down leg13913: hung up locally (jitter <=1 s before: received 872 late 0 lost 0 concealed 0; node tx retransmits so far 0)
```

| Step | Result |
|---|---|
| `rpt fun 1998 *31997` in the VM (inbound, transceive) | Accepted by `asl-node` with the source check on (table entry matches); `!NEWKEY1!`, telemetry and link list at once; VM `rpt nodes 1998`: `T1997` |
| Audio ASL3 to the board (`rpt playback 1998 rpt/goodafternoon`) | A LAN test client on the board received 299 voice frames; the link's jitter buffer: 0 late, 0 lost |
| Audio board to ASL3 (2 s 1 kHz tone from the client, 100 frames) | 108 mini voice frames from the board captured inside the VM |
| `*70` from the client | `T1998,THWTEST-P` |
| Disconnect from ASL3 (`rpt fun 1998 *11997`) | `!!DISCONNECT!!`, HANGUP about 400 ms later; VM `rpt nodes 1998`: `<NONE>` |
| `*31998` from the client (outbound through the table entry, no DNS, no NAT loopback) | Up in 21 ms; VM `rpt nodes 1998`: `T1997, THWTEST-P`; audio both ways as above (299 frames in, 108 out) |
| Disconnect from the board (`*11998`) | Down 418 ms after the command; VM `rpt nodes 1998`: `<NONE>` |
| `rpt fun 1998 *21997` (ASL3 monitors the board) | Up; VM `rpt nodes 1998`: `R1997, RHWTEST-P`; then `*11997` took it down |
| Retransmissions by the board | 0 throughout |

The same day, with `link_allowlist = "1998,1996,1995"`,
`nodes = "1998=<Mac>:4569,1996=192.0.2.1:4569"` and
`dns_domain = "nodes.invalid"`, `radio` NEWs from the Mac (scripted peer)
gave LNK-03's results on hardware:

| Claimed node | Board's lookup | Result |
|---|---|---|
| 1996 | table: 192.0.2.1, elsewhere | REJECT (cause 50); `auth rejected ... denied` |
| 1995 | not in the table; DNS under `nodes.invalid` answers no record | `auth pending ... (node lookup)`, then `node 1995 link from ...: refused (UnknownNode)`, REJECT |
| 1994 | not in `link_allowlist` | REJECT without a lookup |
| 1998 | table: the Mac, matches | Accepted (positive control) |

### Same NAT and NAT loopback

Measured 2026-11-30 on one consumer router, the board registered as the
owner's node on UDP 4570 with a port forward. From a Mac on the same LAN,
the LAN test client called the board three times:

| Called address | Source address the board saw |
|---|---|
| The router's public address (NAT loopback) | The router's public address; the source port was kept |
| The board's LAN address | The Mac's LAN address |
| The public address again | The public address |

So this router rewrites the source of hairpinned traffic to its public
address: a node behind it that links to the board through DNS passes the
strict source check without the same-NAT rule. Other routers deliver
hairpinned traffic from the caller's LAN address; that is what
`allow_same_nat` is for (see [Configuration](../configuration.md#same-nat)).

The rule was exercised on hardware by provisioning the board (registered,
so it knew its public address) with `link_allowlist` = the owner's other
node and 1998, and `nodes = "1998=<the board's own public address>:4569"`,
which is what DNS gives a node behind the same router. `radio` NEWs from the
scripted peer on the Mac, claiming node 1998:

| `allow_same_nat` | Sent to | Board saw | Result |
|---|---|---|---|
| on | LAN address | the Mac's LAN address | Accepted: `leg up ... calling="1998" name="" (same NAT: the lookup gives this node's own public address)` |
| on | public address | the public address | Accepted (exact match) |
| on | LAN address, claiming 1995 (not allowed) | | REJECT |
| off | LAN address | the Mac's LAN address | REJECT (`auth rejected ... denied`) |
| off | public address | the public address | Accepted (exact match) |

Afterwards the board was provisioned back to its normal settings.

### Ten-minute soak with a link up

The link above plus one LAN client, a 2 s 1 kHz tone from the client every
2 minutes (5 tones), 2026-11-30:

| Measure | Result |
|---|---|
| 20 ms ticks | 30 000 run; 0 later than 5 ms; worst 2.4 ms late; 0 skipped |
| Retransmissions during the soak, node to peers / peers to node | 0 / 0 |
| Send errors | 0 |
| Jitter buffer, client leg | 500 received, 0 late, 0 lost, 5 concealed (one at each unkey) |
| DNS queries | 3, all answered (the record's 300 s TTL expired twice) |
| Internal heap low-water | 174 KiB free of 371 KiB (197 KiB used at peak) |
| PSRAM low-water | 8054 KiB free of 8192 KiB |
| Least free stack | node 3.3 KB of 10 KB, DNS 3.5 KB of 6 KB, registration 7.7 KB of 12 KB, main 4.6 KB of 8 KB |

### Memory

The project's budget is 280 KiB of the ESP32-S3's 512 KiB internal SRAM
with Bluetooth on: Bluetooth onboarding and the web server both fit within it. Internal RAM in use is **static** (IRAM code and DRAM data, from
the ELF; `build-firmware` prints it) plus the **internal heap used at peak**
(the status line's `used at peak`).

Measured on this board under the standard load: a node link (the board
linked out to the ASL3 reference VM's node 1998 through its static node
table) and two LAN clients, a 2 s 1 kHz tone every 30 s, for 10 minutes.
"Before" (2026-11-30) is the firmware with only the measurement changes
below. "Tried" added every setting tried, including two that are not
shipped (FreeRTOS and heap functions in flash). "Shipped" is what
`sdkconfig.defaults` holds, measured 2026-12-01 in three soaks with the
display feature off and one with it on (the harness client with the #58
fix; console read without restarting the board).

| | Before | Tried | Shipped, display off | Shipped, display on |
|---|---|---|---|---|
| Static IRAM | 88.0 KiB | 54.5 KiB | 70.2 KiB | 79.2 KiB |
| Static DRAM (data + bss) | 40.5 KiB | 39.5 KiB | 40.3 KiB | 41.2 KiB |
| Internal heap available | 339 KiB | 373 KiB | 356 KiB | 347 KiB |
| Internal heap used at peak | 165 KiB | 153 KiB | 152 KiB (all three runs) | 177 KiB |
| **Internal RAM in use at peak** | **293.5 KiB** | **247.5 KiB** | **262.6 KiB** | **297.4 KiB** |
| 20 ms ticks later than 5 ms | 0 of 33 000 | 0 of 33 000 (two runs) | 0 of 33 000 in each run | 0 of 33 000 |
| Worst tick lateness | 3.8 ms | 4.6 ms, 2.6 ms | 2.1, 2.7, 2.7 ms | 2.5 ms |
| Retransmissions, node to peers / peers to node | 0 / 0 | 0 / 0 | 0 / 0, 0 / 0, 0 / 1 | 0 / 0 |
| Failed calls | 0 | 0 of 3 completed starts (2 failed, see below) | 0 | 0 |
| Least free stack: node thread, main task | 5.2 KB of 12 KB, 4.6 KB of 8 KB | 3.2 KB of 10 KB, 2.6 KB of 6 KB | 2.9 KB of 10 KB, 2.6 KB of 6 KB | same; display thread 4.9 KB of 8 KB (PSRAM) |

**With the display feature off the node is under the 280 KiB budget; with
it on it was 17.4 KiB over** before the display's frames moved to PSRAM (below): the display adds 9.8 KiB of static RAM (the SPI
driver's interrupt code in IRAM) and about 25 KiB of heap at peak (frame
buffers under 16 KiB each, which ESP-IDF serves from internal RAM first).

**Display frames in PSRAM (issue #76; verified on hardware).**
Everything the `display` thread allocates now comes from PSRAM: the
rendered frames, the two panel images (reused, no longer allocated per
refresh) and the scene text. A global allocator in the display crate
(`sys::PsramForChosenThreads`) does this for the threads that opt in, and
only the display thread does; every other thread is served exactly as
before. What stays internal, and why:

- the SPI driver's interrupt code (IRAM, static, unchanged);
- a 64-byte copy buffer, allocated by the main task: every command byte,
  parameter and RAM byte is copied through it before it reaches the SPI
  driver, because the driver's interrupt handler can run while the flash
  cache is off (an NVS or update write), when PSRAM cannot be read. The
  panel runs without DMA, so no DMA-capable buffer is needed.

Measured on the E290 (2026-12-01) with the display frames in PSRAM (#76), the announcements and
the LAN web UI together, as node 123456, under a link and two clients with
the web UI's status page polled every 2 s:

| | Display off | Display on |
|---|---|---|
| Static IRAM + DRAM | 110.8 KiB | 120.7 KiB |
| Internal heap used at peak | 155 KiB | 158 KiB |
| **Internal RAM in use at peak** | **265.8 KiB** | **278.7 KiB** |
| 20 ms ticks later than 5 ms | 1 (9.6 ms, in the minute the link and clients were set up); steady state worst 1.7 to 2.9 ms | 0 (worst 3.2 ms, across 6 panel refreshes) |

**Both are under the 280 KiB budget, the display build only just: 1.3 KiB
of margin.** Any feature that adds internal RAM with the display on needs
its own room first. (With the FreeRTOS and heap functions in flash, below,
the display build has about 24 KiB of margin.) Web UI saves
landing during panel refreshes (54 of 54 accepted, no reset) exercised the
internal copy buffer with the flash cache off.

**UDP sends off the node thread (2026-12-02, node 123456).** The node
thread now copies each outgoing datagram into an 8 KiB send ring in PSRAM
and a `udp-send` thread on core 0 sends it (see
[Development](../development.md)). Measured on the E290:

| | Before | With the send ring |
|---|---|---|
| Node-thread time for the frame that brings a leg up | 6.5 to 7.8 ms | 1.5 ms |
| Five call-setup sequences | | 0 ticks later than 4 ms (worst 1.6 ms) |
| 10-minute soak, link and two clients | | 0 late ticks (worst 2.8 ms); ring 0 dropped, high-water 592 of 8192 B |
| **8 legs** (7 clients and a link), the first such run on hardware | | 0 late ticks, 0 dropped, high-water 2352 B |
| Call setup, median | | 27 ms |
| Internal RAM in use at peak, display on | 278.7 KiB | 120.7 static + 159 heap = **279.7 KiB: 0.3 KiB under the 280 KiB budget** |

The 60 s status line reports the ring as `tx queue dropped N max M of
8192 B` (datagrams refused because the ring was full, and its high-water
mark). At the far end the board's voice frames were spaced 20.03 ms apart
on average, as before; the spread (standard deviation 4.6 ms, worst gap
84 ms, against 3.6 ms and 55 ms in a shorter run on `main`) has **not been
shown to be different: a longer like-for-like capture is still owed.** No
frame arrived late or was lost at the far end.

The one received retransmission (third display-off run) was a full frame a
peer re-sent once mid-run, not a call-setup frame; the board sent none, and
no tick was late. The worst lateness of each run came in the minute the link
and clients were set up or torn down; in the steady state each minute's
worst was 1.2 to 2.1 ms.

**The two settings first left out, now on (soaked 2026-12-02).**
`CONFIG_FREERTOS_PLACE_FUNCTIONS_INTO_FLASH` and
`CONFIG_HEAP_PLACE_FUNCTION_INTO_FLASH` move about another 16 KiB out of
IRAM (about 24 KiB with the display). They were left out after the "Tried" runs saw
two first-call failures (in two of five soaks) and a USB console hang.
Both were later traced elsewhere: the call failures to the harness client
(#58, fixed), the USB hang to the old `monitor`'s DTR/RTS restart (#62).
What they cost: the FreeRTOS and heap functions a task calls run from flash
(cached), so a cache miss makes them slower; ESP-IDF keeps everything an
interrupt handler may call in IRAM.

Measured on the E290 with UDP sends off the node thread (#85), node
123456, display on, under a link and two clients:

| | UDP sends off the node thread | Plus these two settings |
|---|---|---|
| Static IRAM + DRAM | 120.7 KiB | 96.8 KiB |
| Internal heap used at peak | 159 KiB | 159 KiB |
| **Internal RAM in use at peak** | **279.7 KiB** | **255.8 KiB: about 24 KiB under the 280 KiB budget** |
| 20 ms ticks later than 5 ms | 0 | 0 (worst 4.7 ms) |
| Worst tick in a steady minute | about 1.8 ms | 2.4 to 4.0 ms |
| 8 legs (7 clients and a link) | 0 late ticks, 0 dropped | 0 late ticks, 0 dropped, send-ring high-water 3000 B |
| Call setup, median | 27 ms | 37 ms |

The cost shows: steady-state ticks run later and call setup is slower,
both still well inside their limits. On their own, without sends off the
node thread, these settings made the spike when a leg comes up worse
(13.3 ms against 9.6 ms), so they ship only together with that change.
Far-end spacing of the board's voice frames: mean 20.03 ms; standard
deviation 4.4 ms and worst gap 77 ms, against 4.6 ms and 84 ms without
these settings. That is **not shown to be different; a longer like-for-like
capture is still owed.**

The earlier figure of "about 330 KB" added the status line's old "used at
peak", which counted ESP-IDF's internal DMA reserve twice: with PSRAM in the
heap, ESP-IDF allocates 32 KiB of internal RAM at boot
(`CONFIG_SPIRAM_MALLOC_RESERVE_INTERNAL`) and adds it back as a region of
its own, so it appeared both as used and as part of the total. The status
line now counts it once (the same "before" firmware reads 197 KiB used at
peak the old way, 165 KiB the new way).

What changed (`firmware/sdkconfig.defaults`):

| Change | Saves |
|---|---|
| Wi-Fi's hot paths ran from flash: `CONFIG_ESP_WIFI_IRAM_OPT=n`, `CONFIG_ESP_WIFI_RX_IRAM_OPT=n`. **Undone 2026-12-18** (#103, see [Eight talkers at once](#eight-talkers-at-once-br-03)) | 17.8 KiB of IRAM |
| FreeRTOS and heap functions in flash, `CONFIG_FREERTOS_PLACE_FUNCTIONS_INTO_FLASH`, `CONFIG_HEAP_PLACE_FUNCTION_INTO_FLASH` (on since 2026-12-02, see above) | 16.6 KiB of IRAM |
| Unused Wi-Fi features off: access point, WPA2-Enterprise | about 1 KiB of DRAM (and flash) |
| Task stacks sized from measured high-water marks, at least 1.4x the most used: main 8 → 6 KB, idle tasks 4 → 1.5 KB each, system event task 4 → 3 KB, esp_timer task 3.5 → 2 KB, node thread 12 → 10 KB | about 11.5 KiB of heap |

Not changed then: the static Wi-Fi buffers stayed at 10 RX and 10 TX (about
32 KiB). Since 2026-12-18 they are 16 and 16, with Wi-Fi and lwIP hot paths
in IRAM (#103, below);
Bluetooth was not enabled at the time of these measurements (it is now, for onboarding: see the status table); TLS, Wi-Fi
and lwIP dynamic buffers were already in PSRAM; log levels were left alone
(their strings are in flash). The node thread's stack stays in internal RAM
because it is the audio thread.

The largest remaining consumers: ESP-IDF's static Wi-Fi buffers and Wi-Fi
task, lwIP, the Rust allocations smaller than 16 KiB (ESP-IDF serves those
from internal RAM first, `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`), and the
node thread's stack. `python firmware/tools/ram_report.py <elf> --top 20`
lists the largest IRAM and DRAM symbols.

Earlier figures, for the record: with client calls only, 230 KiB of internal
heap used at peak by the old count (two clients, 5 minutes); with node links
and DNS, 197 KiB (link and client, 10 minutes); static about 131 KB.

The CPU runs at a fixed 240 MHz, the chip's maximum (160 MHz before 2026-12-18).

### Eight talkers at once (BR-03)

2026-12-18, `display` build, scripted clients on a Mac on the same LAN,
every client sending a tone for 10 minutes (`scenarios/test_load.py`,
#103). The board had no links.

| | 10 RX / 10 TX buffers, Wi-Fi in flash | 16 / 16, Wi-Fi and lwIP in IRAM |
|---|---|---|
| 7 talkers | 10 minutes, no reset; 99.96 % or more of each leg's frames; one 180 ms gap; 46 send errors | not rerun |
| 8 talkers | task watchdog reset after about 4 minutes (`wifi` task on core 0); 192 frames dropped from the send ring first | **passed**: 99.99 % or more of each leg's frames, longest gap 100 ms, 13 send errors, nothing dropped, every PING answered |
| Worst tick | 4.0 ms late | 1.9 ms late |
| Internal heap low-water | 165 KiB free | 110 KiB free (221 KiB used at peak) |
| Static internal RAM (display build) | 104.6 KiB | 134.8 KiB |

The extra 30 KiB of IRAM and about 19 KiB of buffers fit easily; the
MagTag keeps the old settings
(`sdkconfig.defaults.esp32s2`). This is past the 280 KiB budget above,
which predates running boards at full capacity (AGENTS.md rule 9).

### Power saving: off

No power saving runs on the E290 (AGENTS.md, rule 9): Wi-Fi power save is
off (the status line shows `Wi-Fi power save off`, and the platform puts it
back with a warning if anything turns it on), and power management, light
sleep, tickless idle, frequency scaling and radio power-down are pinned off
in `firmware/sdkconfig.defaults` (checked in the effective `sdkconfig`). The
one exception is the e-ink controller's deep sleep between display updates,
below.

### Call setup failures (issue #58)

2026-12-01. Now and then a LAN client call failed during setup with INVAL
right after AUTHREQ. The cause was the test client, not the node: when the
board's first reply reached the client late (0.5 s or more: the first call
after boot, or after minutes of silence), the client re-sent its
empty NEW, got two CALLTOKENs back to back, and took the second one's
source call number (1) as the call's. Its AUTHREP went to call 1 and the
board answered INVAL, as it should. The board answered every NEW within
2 ms and its 20 ms tick never stalled; where the reply waited is in the
next section. Fixed in the harness client; covered by scenario TOK-03.

| Run | Client | Calls | Failed |
|---|---|---|---|
| Warm board, varied gaps, some at a status line | old | 120 | 1 (INVAL after AUTHREQ) |
| First call after a restart | old | 2 | 1 (INVAL after AUTHREQ) |
| Varied gaps plus four 310 s idle gaps | fixed | 100 | 0 (the late reply did not recur in this run) |

The board logs every call-setup frame it receives or sends (rate-limited
to 60 lines a minute in each direction), with the board's millisecond clock
(for a sent frame, when the sender thread sent it):
`setup: rx New from <address> src call 16316 dst call 0 oseq 0 iseq 0 token 0
bytes at 64412 ms`. Tokens, challenges and MD5 results are never logged.

### Late first reply after five minutes of silence (issue #62)

2026-12-01. After five minutes with no traffic between the board and a LAN
host, the first packet the board sends that host can arrive 0.4 to 1.6 s
late. Measured with 50 LAN client calls (the fixed harness client, firmware
on `main` plus #63 and #72, Wi-Fi power save off), each after a set time
with no traffic between the Mac and the board:

| Silence before the call | Calls | First reply, median | Later than 100 ms |
|---|---|---|---|
| 30 s | 10 | 11.9 ms | 0 |
| 60 s | 10 | 13.3 ms | 0 |
| 120 s | 10 | 13.7 ms | 0 |
| 300 s | 10 | 18.6 ms | 1 (1230 ms) |
| 300 s, the Mac pings the gateway first | 5 | 16.4 ms | 2 (440 and 1567 ms) |
| 300 s, the Mac pings the board first | 5 | 9.5 ms | 0; one ping took 926 ms |

All 50 calls connected. What the evidence shows:

- **The delay is on the way from the board to the Mac.** In the late calls
  the board received the client's NEW and each re-sent NEW on time
  (500 ms apart, as sent), and answered each within 2 ms. The client then
  received all of those answers together, 1.5 ms apart, 1.2 or 1.6 s after
  its first NEW. Packets from the Mac to the board were never late.
- **It is not call setup.** When the Mac pinged the board first, the ping
  took the delay (926 ms) and the call right after it was fast. It is the
  first packet of any kind from the board to that host.
- **It only follows about five minutes of silence**, never 30 to 120 s.
- **Not Wi-Fi power save:** it is off on the board throughout.

This matches how ESP-IDF's lwIP handles ARP: an entry for a host lasts
300 s and is refreshed only while it is used (`ARP_MAXAGE`), so after five
silent minutes the board must ask for the Mac's hardware address again
before it can send. Packets wait in a queue meanwhile and go out together
once the answer comes (`ARP_QUEUEING`). An unanswered request is repeated
by a 1 s timer. A delay of 0.4 to 1.6 s fits a first ARP request that went
unanswered and a repeat that was answered. Why the first request went
unanswered (a broadcast lost over Wi-Fi, or the access point or the Mac
holding it) could not be seen: capturing packets on the Mac needs root.
The same applies to the first call after a restart, when the ARP table is
empty.

Effect: a LAN client's first call after five quiet minutes can take up to
about 1.6 s to set up. IAX2 retransmission covers it, and clients connect
normally. Internet peers are reached through the gateway, and a registered
node sends to it at least every 60 s, which keeps that entry fresh (lwIP
renews an entry that is in use before it expires); this was not measured
separately. The
ESP-IDF configuration exposes neither the ARP lifetime nor static entries
for a station, so nothing in `sdkconfig.defaults` changes this; the
options are listed on issue #62.

## Manual check: an ASL3 node linking in

What the inbound-link results above were produced with, to repeat after a
change to links or auth. It needs only the board, a Mac on the same LAN and
the ASL3 reference VM; the board runs as the VM's private node 1997 and is
never registered.

1. Make a separate provisioning file (gitignored names end in `.local.toml`)
   from your `firmware/secrets.toml`: `node_number = "1997"`, **no
   `node_password`**, `link_allowlist = "1998"`, and
   `nodes = "1998=<the Mac's LAN address>:4569"`. Keep Wi-Fi, `iax_port` and
   a client account with `may_command = "true"`.
2. `flash e290 --no-provision`, then
   `provision --secrets firmware/secrets.<name>.local.toml`.
3. `reference/asl3/down`, then
   `ASL3_DUT_ADDR=<board's LAN address>:<iax_port> reference/asl3/up`. The VM's
   node table then sends 1997 to the board, its firewall lets out exactly
   that address and port (still nothing else), and its IAX2 port is
   forwarded on the Mac's LAN address instead of 127.0.0.1. `up` prints the
   table entry to give the board.
4. Start `monitor --seconds 900 --log board.log` in another terminal.
5. In the VM: `reference/asl3/ssh "sudo asterisk -rx 'rpt fun 1998 *31997'"`.
   Expect `leg up ... kind=Node ... calling="1998"`, `!NEWKEY1!` and the
   link list on the board, and `T1997` in `rpt nodes 1998`.
6. Connect the LAN test client to the board; check its link list is
   `L T1998`; `rpt playback 1998 rpt/goodafternoon` in the VM must reach it,
   and a tone from it must reach the VM (`tcpdump` in the VM, UDP from port
   `iax_port`).
7. Disconnect from the VM (`*11997`), relink from the board (`*31998` from the
   client: goes through the table entry), disconnect from the board (`*11998`).
   Repeat with `*21997` for a monitor link.
8. Restore: `provision` (your normal settings), `reference/asl3/down`, and
   `reference/asl3/up` without `ASL3_DUT_ADDR`. Delete the test file.

The rejections (LNK-03) and the same-NAT rule are checked with `radio` NEWs
from the scripted peer (`asterism_conformance.peer`), as in the tables above;
on the host they are scenarios LNK-03 and LNK-06.

## Pins

From the board's published variant files (Meshtastic's `variant.h` and
arduino-esp32's `pins_arduino.h`). Default builds use the LED and the second
button (Bluetooth onboarding); the `display` feature also uses the e-ink
pins and Vext.

| Function | GPIO |
|---|---|
| LED (white; not fitted on the earliest board revision) | 45 |
| BOOT button | 0 |
| Second button: Bluetooth onboarding (long press opens a window, short press admits a client); read with the internal pull-up, low when pressed (long press verified on the board; short-press admission not yet) | 21 |
| E-ink power (Vext, high = on) | 18 |
| E-ink SPI: MOSI, SCK, CS, DC, RST, BUSY | 1, 2, 3, 4, 5, 6 |
| SX1262: CS, SCK, MOSI, MISO, RST, BUSY, DIO1 | 8, 9, 10, 11, 12, 13, 14 |
| Battery ADC, ADC enable | 7, 46 |
| I2C SDA, SCL | 39, 38 |

GPIO0, 45 and 46 are ESP32-S3 strapping pins; firmware drives GPIO45 only after
boot.

## E-ink status screen

Built with `--features display`; default builds and releases have no
display code. The driver has run on the E290 (see [Bring-up
results](#bring-up-results-2026-11-30)), and full refreshes were seen by eye
on 2026-12-02. Partial refreshes, with a waveform the driver loads, were
seen by eye to update the glass cleanly on 2026-12-17 (issue #98).

### The panel

| | | Source |
|---|---|---|
| Panel | DKE DEPG0290BNS800, 2.9", 128 × 296 black and white (used here landscape, 296 × 128) | Meshtastic's E290 driver header and GxEPD2 fork (GPL-3.0; read for the part numbers only, no code used) |
| Controller | Solomon Systech SSD1680 (SSD1680Z8) | as above |
| Command set, sequences, BUSY polarity, SPI limit (20 MHz write) | SSD1680 datasheet rev 1.4 (April 2021) | Solomon Systech |
| Pins: SDI 1, CLK 2, CS 3, DC 4, RST 5, BUSY 6; Vext 18, high = on, powers the panel only | arduino-esp32 `variants/heltec_vision_master_e290/pins_arduino.h` (LGPL-2.1) and Meshtastic `variants/esp32s3/heltec_vision_master_e290/variant.h` (GPL-3.0); pin numbers only | |
| The panel's first column is the controller's source 8, so its RAM window was first set to start at byte 1; on the real panel that left a band of noise, and byte 0 is right (#59) | Meshtastic's driver header (a note, no code used), then the panel | |

The driver (`firmware/asterism-plugin-display-e290/src/ssd1680.rs`) was
written from the datasheet. Each update powers the panel if needed (Vext),
resets the controller, sets 296 gate lines, X-then-Y RAM entry and the RAM
window, writes both RAMs, runs the update and puts the controller into
deep sleep mode 1. A full refresh runs the OTP waveform (display mode 1,
`0x22` = `0xF7`). A partial refresh writes the old image to RAM `0x26`,
loads the driver's own waveform into the LUT register (`0x32`, with the
gate, source and VCOM voltages) and runs display mode 2 without loading
the OTP's (`0x22` = `0xCF`): the OTP's mode 2 waveform ran (240 ms) but
changed nothing on this panel (2026-12-02). The loaded waveform drives
changed pixels for 11 frames and gives unchanged ones a single frame of
their own colour; it was seen by eye to update the glass cleanly on
2026-12-17. Each refresh logs its kind,
times, whether BUSY went high and back low, and the scene's `state=`.
SPI2 runs at 4 MHz without DMA.

What is drawn and when the panel refreshes come from
`asterism-plugin-display-status` (see [Plugins](../plugins.md#display-status-the-status-screen));
the screens it draws are in [docs/images/display](../images/display/). A
`display` thread on core 0 at priority 2 (stack 8 KB in PSRAM) receives the
node's status once a second over a bounded channel from the main task,
keeps only the newest, and does all SPI work; the node thread on core 1
never waits for it. A display that fails to start is logged and the node
runs without it.

The controller's deep sleep between updates is the one deliberate exception
to the no-power-saving rule, by the maintainer's decision of 2026-11-30: it
protects the panel, and the panel is not on the packet or audio path.

### Bring-up checklist

For whoever has the board. Record results on this page with the date, then
move the status row above to *Verified on hardware*. This checklist was for
the first bring-up; the results are in the status table.

1. **Build and flash.** NVS (the provisioned settings) is left as it is:

   ```sh
   flash e290 --features frame-log --no-provision
   ```

   (`frame-log` turns on `display` and logs each frame's checksum at info
   level; a plain `--features display` build leaves that line out.) Then
   start `monitor --seconds 900 --log display.log` in the background.
   Every refresh logs, besides its timing, `display: frame fnv1a 0x… (panel
   RAM fnv1a 0x…); scene …`. Paste the scene into `cargo run -p
   asterism-plugin-display-status --example frame-checksum -- '<scene>'`
   (add `--pbm frame.pbm` to see it): the checksum must match the board's.
   That checks the rendering on the board, not what the panel shows.
2. **First image.** The log shows `display: e-ink status screen on (SSD1680,
   SPI 4 MHz, ...)`, then `display: full refresh N ms (...)`. The panel
   flashes and shows the *Starting* screen (callsign and node number, then
   *Starting*, *Joining Wi-Fi*). About 5 s later a partial refresh shows the
   node's screen, compared with
   [idle-registered.png](../images/display/idle-registered@3x.png):
   - nothing at all: check Vext (GPIO18 high), then BUSY: a `refresh failed:
     panel BUSY still high` line means the controller never finished;
   - upside down: set `ROTATE_180` in `ssd1680.rs`;
   - mirrored, or a band of noise or an 8-pixel shift at one long edge: the
     RAM window offset (`RAM_X_START`) or the scan direction is wrong;
     note which;
   - black and white swapped: note it (the driver writes 1 = white).
3. **Partial refresh.** From the LAN test client, link the owner's own node
   (`*3`, with `link_allowlist` set as for any hardware link test), wait,
   then unlink (`*1`). Each change should appear within about 5 s of the
   last unkey, as a partial refresh (no full black-white flash). If partial
   refreshes change nothing, or leave a visibly wrong image, the panel's OTP
   has no usable display mode 2 waveform and the driver needs one of its
   own; record what was seen.
4. **Refresh times.** Note the `full refresh N ms` and `partial refresh N ms`
   figures (BUSY time) and the init and SPI times from the log; Heltec does
   not publish them. Add them here.
5. **Deferral while keyed.** Send a 10 s tone from the client while a link
   change is pending: no `display:` line may appear while the leg is keyed,
   and one should follow within about 5 s of the unkey.
6. **Ghosting.** Make about 30 link changes at least 5 s apart and look for
   faint traces of earlier text; the 31st refresh is full (the log counts
   them) and should clear them. Leave the board idle for 30 minutes after a
   partial refresh: one full refresh should follow, then none while nothing
   changes.
7. **Audio timing (the issue's "Done when").** Repeat the ten-minute soak
   above (a link and a client, a 2 s tone every 2 minutes) with link changes
   between tones so the panel refreshes during the soak. The status line
   should still show 0 ticks later than 5 ms and a worst lateness close to
   the 2.4 ms measured without the display; note the internal heap low-water
   and the display thread's least free stack (on each `display:` line).
8. **Other screens.** With Wi-Fi off at the access point, the *No Wi-Fi*
   screen should follow the first `Wi-Fi: reconnect failed` line (the main
   task checks Wi-Fi every 10 s and waits out each reconnect attempt), and
   the node screen should return once Wi-Fi is back. After `espflash erase-flash` and a flash without provisioning, the
   *Not provisioned* screen should show.

### Bring-up results (2026-11-30)

Firmware 0.1.0 at main with the display driver merged, `--features display`. For link
changes without touching another owner's node, the board ran as the ASL3
reference VM's private node 1997 (unregistered, static table entry for
1998, as in [Manual check](#manual-check-an-asl3-node-linking-in)); a LAN
test client stayed connected and linked and unlinked 1998 every 9 s,
25 times, with a 2 s tone every fourth cycle (about 10 minutes, 55
refreshes).

Measured from the board (no panel inspection):

| | Result |
|---|---|
| Panel answers (BUSY goes high on master activation and back low) | Yes: 55 of 55 refreshes, no `refresh failed`, no BUSY timeout |
| Full refresh (display mode 1, BUSY high) | 3311 to 3312 ms (2 refreshes) |
| Partial refresh (display mode 2, BUSY high) | 238 to 243 ms (53 refreshes): far shorter than a full one, so the controller ran a distinct, shorter waveform from its OTP |
| Reset and initial settings | 83 ms on the first update (Vext power-up), 32 to 33 ms after |
| Writing both RAMs (9.5 KB at 4 MHz) | 23 to 24 ms |
| Refresh pattern | First full, 30 partials, the 31st full, then partials: as the policy says |
| Frames sent vs host render | 55 of 55 identical (7 distinct scenes: *Starting*, idle unregistered, one client, client and link, last-heard after a tone, …), by `frame-checksum` |
| Deferral while keyed | Unlink sent, then the client keyed for 10 s: no refresh while keyed; the partial refresh followed 0.8 s after the unkey |
| 20 ms ticks during the run | 33 000, 0 later than 5 ms, worst 4.7 ms (2.4 to 3.8 ms in runs without the display); 0 node retransmissions |
| Display thread stack | 4.9 KB least free of 8 KB (in PSRAM) |
| Internal heap used at peak | 218 KiB by the status line's count (197 KiB in the link soak without the display): about 21 KiB more, mostly frame buffers |
| Deep sleep after each update | Command sent every time; current draw not measured |

Not checked in that run: anything that needs eyes on the panel. The picture,
its orientation and edges, and partial refreshes were seen by eye later (the
status table has the dates). The 30-minute idle full refresh has no record. The
reference images are in
[docs/images/display](../images/display/).

## Flashing

```sh
devenv shell
flash e290      # build, flash, provision from firmware/secrets.toml
monitor
```

The USB-C port goes straight to the ESP32-S3, so espflash enters the
bootloader without buttons. If a board still runs its factory or Meshtastic
firmware, the first `flash` can fail with "Error while connecting to device"
because the serial port changes name as the chip resets; run `flash` again. See
[Installation](../installation.md).
