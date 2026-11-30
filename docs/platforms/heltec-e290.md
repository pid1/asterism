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
| DTMF commands `*1`, `*2`, `*3`, `*70` from the test client (`test_may_command`) | Verified on hardware (`*76` in host tests only) |
| Outbound node link to an ASL3 3.10.9 node, transceive and monitor | Verified on hardware |
| `link_allowlist` | Verified on hardware (a command to another node is refused without a DNS query) |
| Inbound node links from an ASL3 node (`asl-node`, source IP checked) | Built in; not yet exercised on hardware (verified against the ASL3 reference VM with `asterism-host`) |
| LED heartbeat | Firmware toggles the LED every second; not yet checked by eye |
| E-ink status screen (`asterism-plugin-display-e290`, `display` feature, off by default) | Built; never run on hardware (see [E-ink status screen](#e-ink-status-screen)) |
| SX1262 mesh receive (Meshtastic, MeshCore) | Planned, optional |
| BLE onboarding, encrypted NVS, web UI, OTA | Planned |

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
| Least free stack | node 3.3 KB of 10 KB (since raised to 12 KB), DNS 3.5 KB of 6 KB, registration 7.7 KB of 12 KB, main 4.6 KB of 8 KB |

### Memory

| | Before (client calls only) | Now (with node links and DNS) |
|---|---|---|
| Internal heap used at peak, idle 1 minute after boot | 217 KiB | 190 KiB |
| Internal heap used at peak, under load | 230 KiB (two clients, 5 min) | 197 KiB (link + client, 10 min; 2 KB more with the 12 KB node stack) |
| Static internal RAM (IRAM code, DRAM data, BSS) | about 131 KB | not re-measured (the new code is in flash) |

What changed: the HTTPS and DNS threads' stacks are in PSRAM; the main task
stack went from 16 to 8 KB and the node thread's from 16 to 12 KB, sized
from measured high-water marks (the status line reports them); and Wi-Fi and
lwIP allocate their dynamic buffers from PSRAM
(`CONFIG_SPIRAM_TRY_ALLOCATE_WIFI_LWIP`), with the static Wi-Fi buffers held
at 10 RX and 10 TX (that option otherwise raises them to 16 each, which costs
more internal RAM than it saves). Audio timing did not change (above).

Together that is about 330 KB of the 512 KB internal SRAM, still over the
project's internal-RAM budget of 280 KB. Most of the rest is ESP-IDF, Wi-Fi
and lwIP.

The CPU runs at ESP-IDF's default 160 MHz.

## Pins

From the board's published variant files (Meshtastic's `variant.h` and
arduino-esp32's `pins_arduino.h`). Default builds use only the LED; the
`display` feature also uses the e-ink pins and Vext.

| Function | GPIO |
|---|---|
| LED (white; not fitted on the earliest board revision) | 45 |
| BOOT button | 0 |
| Second button | 21 |
| E-ink power (Vext, high = on) | 18 |
| E-ink SPI: MOSI, SCK, CS, DC, RST, BUSY | 1, 2, 3, 4, 5, 6 |
| SX1262: CS, SCK, MOSI, MISO, RST, BUSY, DIO1 | 8, 9, 10, 11, 12, 13, 14 |
| Battery ADC, ADC enable | 7, 46 |
| I2C SDA, SCL | 39, 38 |

GPIO0, 45 and 46 are ESP32-S3 strapping pins; firmware drives GPIO45 only after
boot.

## E-ink status screen

Built with `--features display`; default builds and releases have no
display code. **The panel driver has never run on hardware**: everything in
this section is from documentation, and the bring-up checklist below is how
it gets verified.

### The panel

| | | Source |
|---|---|---|
| Panel | DKE DEPG0290BNS800, 2.9", 128 × 296 black and white (used here landscape, 296 × 128) | Meshtastic's E290 driver header and GxEPD2 fork (GPL-3.0; read for the part numbers only, no code used) |
| Controller | Solomon Systech SSD1680 (SSD1680Z8) | as above |
| Command set, sequences, BUSY polarity, SPI limit (20 MHz write) | SSD1680 datasheet rev 1.4 (April 2021) | Solomon Systech |
| Pins: SDI 1, CLK 2, CS 3, DC 4, RST 5, BUSY 6; Vext 18, high = on, powers the panel only | arduino-esp32 `variants/heltec_vision_master_e290/pins_arduino.h` (LGPL-2.1) and Meshtastic `variants/esp32s3/heltec_vision_master_e290/variant.h` (GPL-3.0); pin numbers only | |
| The panel's first column is the controller's source 8, so its RAM window starts at byte 1 | Meshtastic's driver header (a note, no code used) | |

The driver (`firmware/asterism-plugin-display-e290/src/ssd1680.rs`) was
written from the datasheet. Each update powers the panel if needed (Vext),
resets the controller, sets 296 gate lines, X-then-Y RAM entry and the RAM
window, writes both RAMs, runs the OTP waveform (display mode 1, `0x22` =
`0xF7`, for a full refresh; display mode 2, `0xFF`, for a partial one, with
the old image in RAM `0x26`) and puts the controller into deep sleep mode 1.
SPI2 runs at 4 MHz without DMA.

What is drawn and when the panel refreshes come from
`asterism-plugin-display-status` (see [Plugins](../plugins.md#display-status-the-status-screen));
the screens it draws are in [docs/images/display](../images/display/). A
`display` thread on core 0 at priority 2 (stack 8 KB in PSRAM) receives the
node's status once a second over a bounded channel from the main task,
keeps only the newest, and does all SPI work; the node thread on core 1
never waits for it. A display that fails to start is logged and the node
runs without it.

### Bring-up checklist

For whoever has the board. Record results on this page with the date, then
move the status row above to *Verified on hardware*.

1. **Build and flash.** `flash` builds without the feature, so build and
   flash the app by hand; NVS (the provisioned settings) is left as it is:

   ```sh
   build-firmware e290 --features display
   cd firmware && espflash flash --non-interactive \
     --bootloader target/xtensa-esp32s3-espidf/release/bootloader.bin \
     --partition-table partitions.csv \
     target/xtensa-esp32s3-espidf/release/asterism-e290
   ```

   Then start `monitor --seconds 900 --log display.log` in the background.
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
     RAM window offset (`RAM_X_START`, try 0) or the scan direction is wrong;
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
