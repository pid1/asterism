# Configuration

The firmware image holds no credentials and no node settings, so the same
image works for everyone. Each board keeps its settings in its own flash, in
the NVS partition (namespace `asterism`), and reads them at boot. You put them
there at flash time with `flash` (which ends by provisioning), later with
`provision` alone, over Bluetooth LE from a phone or laptop
([Bluetooth onboarding](#bluetooth-onboarding); E290, generic and Nanit
builds, verified on the E290 built with its screen, not yet with pairing by
button press; the MagTag has no Bluetooth),
or from the [web UI](#the-web-ui) on your local network.

## Security today: read this

**NVS is not encrypted unless you harden the board.** On a normal board
(every board, unless its owner ran `harden apply --execute`) anyone with
physical access can read the Wi-Fi passphrase and the node password back
out of its flash with standard ESP32 tools. Do not give away, sell or leave
unattended a board that holds credentials you care about without erasing it
first (`espflash erase-flash`; on the MagTag, `esptool --chip esp32s2
erase-flash` in download mode).

Hardening (flash encryption and encrypted NVS, and optionally Secure Boot
v2) is opt-in and irreversible. Both are verified on hardware on one Nanit,
taken from development mode to release mode with Secure Boot; turning on
Secure Boot on a fresh board in one step has not been tried. See [Security](security.md#hardening) for
exactly what each mode protects. When `firmware/hardening.local/nvs-keys.bin`
exists, `provision` asks the board whether flash encryption is on
(`esptool get-security-info`, read-only) and encrypts the settings with
those keys only if it is: a board that is not hardened cannot read
encrypted settings. `--nvs-key FILE` or `--plain-nvs` decide it without
asking. Development builds and published images have none of it.

The node password, the Wi-Fi passphrase and client secrets are never
printed by the firmware, by `provision` or by `build-firmware`.

## The settings

| Key in `secrets.toml` | Key in NVS | Required | What it is |
|---|---|---|---|
| `wifi_ssid` | `wifi_ssid` | yes | Wi-Fi network name (2.4 GHz) |
| `wifi_pass` | `wifi_pass` | yes | Wi-Fi passphrase, 8 to 64 characters; `""` for an open network |
| `node_number` | `node_number` | yes | Your AllStarLink node number |
| `node_password` | `node_password` | no | The node's password from the AllStarLink portal. Without it the node runs unregistered |
| `iax_port` | `iax_port` (u16) | no | IAX2 UDP port, default 4569. Must match the port on the node's server record in the portal |
| `callsign` | `callsign` | no | Your callsign, shown on the E290's status screen (display build) and the MagTag's |
| `[[client]]` tables | `cl0_user`, `cl0_secret`, `cl0_cmd` (u8) to `cl7_*` | no | MD5 IAX client accounts, at most 8, each with its own username, secret and `may_command`. See [Client accounts](#client-accounts) |
| `inbound_allow` | `in_allow` | no | Comma-separated node numbers. When set, only these nodes may link in. See [Inbound node lists](#inbound-node-lists) |
| `inbound_deny` | `in_deny` | no | Comma-separated node numbers that may never link in; checked before `inbound_allow` |
| `link_allowlist` | `link_allow` | no | Testing rail. Comma-separated node numbers. When set, the node links out only to these nodes and accepts inbound node links only from them, whatever the inbound lists say. Unset: no restriction |
| `startup_link` | `startup_link` | no | One node number. The node links to it by itself after it starts, and again whenever that link is lost. Must be on `link_allowlist` if that is set. See [The startup link](#the-startup-link) |
| `startup_link_mode` | `startup_mode` | no | `monitor` (default, listen only) or `transceive` (two-way) |
| `test_client_user`, `test_client_secret`, `test_may_command` | written as client account `cl0` | no | The single test client of earlier versions, still accepted: see [Earlier test-client keys](#earlier-test-client-keys) |
| `echo_test` | `echo_test` (u8) | no | `true` adds an echo leg: a single caller hears itself 1 s after it stops talking. Testing only |
| `status_led_gpio` | `status_led_gpio` (u8) | no | Generic ESP32-S3 build only: the GPIO of a plain status LED (lit when high), which then blinks once a second. One of 1, 2, 4 to 18, 21, 38 to 42, 47, 48. Unset: no LED, no GPIO touched. The E290, Nanit and MagTag builds ignore it |
| `nodes` | `nodes` | no | Static node table, consulted before DNS: comma-separated `node=ip:port` entries (port defaults to 4569; IP addresses only, no host names; at most 16 entries). For your own nodes on your LAN. See [The static node table](#the-static-node-table) |
| `dns_domain` | `dns_domain` | no | Zone for node records, default `nodes.allstarlink.org` |
| `allow_same_nat` | `same_nat` (u8) | no | Default `true`. Accept an inbound node link from a LAN address when the calling node's address is this node's own public address. See [Same NAT](#same-nat) |
| `port_mapping` | `port_map` (u8) | no | Default `false`. Ask the router to forward `iax_port` (UDP) to the board with PCP, NAT-PMP or UPnP. Changes the router's settings. See [Networking](networking.md#automatic-port-forwarding) |
| `mesh`, `mesh_network`, `mesh_channel`, `mesh_key`, `mesh_radio`, `tts_key`, `tts_voice` | `mesh` (u8), `mesh_net`, `mesh_chan`, `mesh_key`, `mesh_radio`, `tts_key`, `tts_voice` | no | E290 built with `--features mesh`: read a MeshCore or Meshtastic channel's messages aloud. Off by default. `mesh_key` and `tts_key` are secrets. See [Mesh messages](mesh.md) |
| `statpost` | `statpost` (u8) | no | Default `false`. `true` reports the node's status (links, uptime, totals) to the AllStarLink stats service while it is registered, as ASL3's statpost does. Off: nothing is sent. See [Status reports (statpost)](#status-reports-statpost) |
| `statpost_url` | `statpost_url` | no | Where reports go, `http://` or `https://`. Unset or empty: `http://stats.allstarlink.org/uhandler`, ASL3's |
| `statpost_interval` | `statpost_int` | no | Seconds between reports, 30 to 600. Unset: 60, ASL3's |
| `announce` | `announce` (u8) | no | Default `true`. Audio announcements for `*70` and link changes. See [Announcements](#announcements) |
| `announce_mode` | `announce_mode` | no | Who hears them: `local` (default) or `all`. See [Announcements](#announcements) |
| `webui` | `webui` (u8) | no | Default `true`. The [web UI](#the-web-ui) on port 80 of the board's LAN address. `false` turns it off (the web UI can do that too); only `provision` turns it back on |
| `web_admin_password` | `webui_admin` | no | The web UI's admin password, 8 to 128 characters, not the default. Stored only as a salted hash (see [The admin password record](#the-admin-password-record)), never as text. Unset: the board keeps the admin password it has |
| `ota_url` | `ota_url` | no | One-shot update: after it starts, the board fetches this `http://` or `https://` URL once, installs the package only if it is signed with the board's key, for this board and not older, clears the setting and restarts into the update when no call is up. See [Updates](updates.md#ota_url-over-usb) |
| `ota_allow_older` | `ota_older` (u8) | no | With `ota_url`: `true` also installs an older version. Default `false` |
| `button_gpio` | `button_gpio` (u8) | no | Generic ESP32-S3 build only: the GPIO of a button to ground (read with the internal pull-up) that opens a [Bluetooth onboarding](#bluetooth-onboarding) window. 0 (BOOT on most boards) or any GPIO allowed for `status_led_gpio`, not the LED's. Unset: no button. The E290 uses its own (GPIO21), the Nanit its top button (GPIO0); the MagTag has no Bluetooth |
| `volume` | `volume` (u8) | no | Nanit Light & Sound and Adafruit MagTag builds only: speaker volume, 0 (mute) to 100, default 70 (the MagTag's B and C buttons and the Nanit's volume buttons change and save it) |
| `brightness` | `brightness` (u8) | no | Nanit Light & Sound build only: lamp brightness, 0 (off) to 7 (full, the default). Its brightness buttons change and save it |
| `ble_boot_window` | `ble_boot_window` (u8) | no | Default `false`. `true` opens a 5-minute Bluetooth onboarding window after every power-on, for boards without a usable button. Not on the MagTag (no Bluetooth) |

NVS keys are limited to 15 characters, hence the shorter names for the
client accounts and the link settings. `provision` refuses a node list
(`link_allowlist`, `inbound_allow`, `inbound_deny`) that is not node
numbers, a `nodes` table it cannot parse (it names the entry, never the
address), a `dns_domain` that is not a DNS name, and a client account it
cannot use (below). If a board's NVS holds one anyway (written by hand,
or by an older `provision`), the firmware logs which setting at warn level
(never a value) and:

- a bad `link_allowlist`, `nodes` or `dns_domain`: does not start;
- a bad client account: disables that account only; the others keep
  working;
- a bad `inbound_allow` or `inbound_deny`: refuses **every** inbound node
  link, never ignores the list; clients and outbound links still work;
- a bad `startup_link` or `startup_link_mode`: no startup link; everything
  else works.

See [When a setting is unusable](#when-a-setting-is-unusable).

What the node does with them:

- **No Wi-Fi settings** (a freshly flashed or erased board): it logs
  `config: not provisioned (no Wi-Fi settings in NVS); run `flash` or
  `provision`; or set up over Bluetooth (setup window open)`, idles
  blinking its LED, and keeps a [Bluetooth setup window](#bluetooth-onboarding)
  open; the E290's screen (display build) says `Set up by Bluetooth or USB.`
- **No node number**: it logs that, idles and keeps a Bluetooth setup
  window open.
- **No node password**: it joins Wi-Fi and runs, but logs `registration: no
  node_password in NVS; node … runs UNREGISTERED` and never contacts the
  registration server. It still answers calls on your LAN.
- **With a node password**: it registers with `register.allstarlink.org` over
  HTTPS (certificate checked against ESP-IDF's CA bundle) and logs the
  address and port the server sees.

Inbound calls are accepted from:

- AllStarLink app logins (`allstar-public`, checked with AllStarLink's
  validation service). Both kinds work: App Authentication (ASL002), which
  sends `TOKEN/CALLSIGN` with the callsign in upper or lower case, and the older
  web-transceiver login, which may send only a token;
- other AllStarLink nodes linking in (`asl-node`, IAX2 user `radio`): the
  caller's node number must pass the [inbound node lists](#inbound-node-lists)
  and resolve (static node table first, then AllStarLink DNS) to the IP
  address the call comes from (the port is not compared), or pass the
  [same-NAT rule](#same-nat);
- [client accounts](#client-accounts), each with its own secret (MD5).

Everything else is rejected.

## When Wi-Fi fails

A node is meant to sit on a shelf for months, so it recovers from network
trouble by itself:

- **At power-on without Wi-Fi** (router off, wrong passphrase) the node
  starts anyway and keeps trying; it never restarts in a loop.
- **Wi-Fi lost while running**: it checks every 10 s and reconnects. The
  log says why each drop happened (`reason 201 (the network was not
  found)`, `15 (the passphrase was rejected …)`, `200 (the access point
  stopped answering …)`) and never names the network. Joined but given no
  address (the router's DHCP not answering), it starts over.
- **Back online**: it registers again at once (`registration: network back;
  registering now`) rather than waiting out its retry delay, and does not
  build up that delay while the network is down.
- **A new address from the router**: logged as `Wi-Fi: address changed a ->
  b`; calls and links on the old address drop (as on every AllStarLink
  node) and the node registers from the new one. A port forward still points
  at the old address: give the board a DHCP reservation ([Networking](networking.md)).
- **DNS unreachable**: nodes it already looked up stay reachable at their
  last good address for up to an hour; new lookups fail until DNS is back.
  The static node table never needs DNS.
- **Last resort**: after 60 minutes with no network at all, the node
  restarts once (`restarting as a last resort`); after such a restart, the
  next one waits 6 hours. It never restarts an update that has not yet
  passed its self-test, which would roll it back.
- **Updates and outages**: a new update must reach the network and register
  within 5 minutes or it is rolled back, but time while the access point is
  missing or gone does not count, so a router outage during an update does
  not throw away a good image. A passphrase the new image cannot use still
  counts, and rolls it back.

**Tested on hardware** (a Nanit, 2026-12-18 and 19): power-on without the
network; Wi-Fi lost mid-call on a phone hotspot and back (reconnected,
registered at once, the startup link relinked); and the last resort: with a
network name that does not exist, a summary about every 10 minutes, attempts
backed off to every 5 minutes, one restart at 60 minutes, and after it "the
next one waits 6 h". Not yet on hardware: a new address from the router, and
DNS unreachable.

Calls and links that were up drop within about a minute of the network
going away. The [startup link](#the-startup-link) is placed again a few
seconds after the network is back; other outbound links are not redialled.

## Status reports (statpost)

ASL3 nodes can report their status to the AllStarLink stats service, which
feeds the public node pages (`stats.allstarlink.org`). Asterism can do the
same, off by default: with `statpost = "true"` a board reports while it is
registered (it needs `node_password`), and never otherwise. With it off
(the default), the board sends nothing anywhere for it.

A report is a plain HTTP GET, built exactly as ASL3's app_rpt builds it
(checked against ASL3 posting to a local receiver,
[conformance/captures/asl3/README.md](../conformance/captures/asl3/README.md)):

```text
http://stats.allstarlink.org/uhandler?node=<node>&time=<unix time>&seqno=<n>&nodes=<links>&apprptvers=<version>&apprptuptime=<s>&totalkerchunks=0&totalkeyups=<n>&totaltxtime=<s>&timeouts=<n>&totalexecdcommands=<n>&keyed=<0|1>&keytime=<s>
```

`nodes` lists the node's links, newest first, as `T<node>` (transceive),
`R<node>` (monitor only) or `C<node>` (still connecting); IAX clients are
not listed. `apprptvers` is Asterism's own version, not app_rpt's.
`totalkeyups` and `totaltxtime` count the times audio went out through the
node and for how long, `totalexecdcommands` the link commands run; the
board has no radio yet, so `timeouts` and `keyed` stay 0. Everything in it
is public on the stats pages; it holds no password or key.

When it posts:

- once at start (as soon as the board has a time, below, and is
  registered), then every `statpost_interval` seconds (default 60, at least
  30, at most 600, ASL3's limits);
- within about a second after a link is added or comes up (ASL3: 0.2 s;
  the board looks at its links once a second). A link going away does not
  bring the next report forward, as in ASL3;
- never while the node is not registered: a report due then is dropped, as
  ASL3 does from app_rpt 3.11.0.

The `time` in a report comes from the `Date` header of the registration
server's replies: the board has no other clock, so the first report waits
for the first registration reply.

The log says when the first report went through, and the first failure of
a run of them (the HTTP status or the network error, never more), then
when reports go through again.

Limits:

- **Not verified against the real service.** Asterism is tested only
  against ASL3's own reports, captured with a local receiver; the project
  never posts to `stats.allstarlink.org` in tests. Whether the service
  accepts reports from Asterism (for example with its own `apprptvers` and
  User-Agent) is unknown until an owner turns it on.
- **Carrier-grade NAT.** Public forum reports say the stats service
  authorises a report by matching the address it comes from with the
  node's registered IAX2 address. That is reported, not verified here. If
  it holds, reports fail where the board's outgoing HTTP and its
  registration are seen at different addresses, which can happen behind
  carrier-grade NAT (CGNAT, `100.64.0.0/10`) or other NAT pools.
- **IPv4 only**, as the rest of the board.

## Node links and DNS commands

The node looks node numbers up in its static node table (`nodes`) first,
then in AllStarLink DNS: the TXT record of `<node>.nodes.allstarlink.org`
(or `<node>.<dns_domain>`), which carries the node's IP address and IAX2
port. The query runs on its own low-priority thread, sent over UDP to the DNS
server the board got from DHCP; answers are cached for the record's TTL
(clamped to 30 s to 1 h; "no such node" for 60 s, a failed query for 10 s; at
most 32 nodes). The node thread never waits for DNS.

Links are placed by DTMF commands from a leg allowed to command. On the
board that is a client account with `may_command = "true"`; web logins,
node links and every other client may not.

| DTMF | Command |
|---|---|
| `*3<node>` | Link to a node, transceive |
| `*2<node>` | Link to a node, monitor only (we hear it; it hears nothing from us) |
| `*1<node>` | Disconnect that link |
| `*70` | Status: one line of text in the log, and an [announcement](#announcements) to the leg that asked |
| `*76` | Disconnect all node links |

A node number ends after 6 digits, or after a 1.5 s pause once it has at
least 4; `#` or a 3 s pause cancels. The board logs each command and its
result (`command *3123456 from leg…: connecting 123456 at …`), and the
60-second status lines list every link with its direction, mode, the
other node's own link list and its jitter buffer counters: frames received,
late (after their playout time, duplicates or overflow), lost, concealed,
the depth held, the current target playout delay (it starts at 60 ms and
adapts between 40 and 300 ms) and frames dropped to shorten that delay. A
transmission that ends with an UNKEY is not concealed; one that just stops
fades out over 60 ms of concealment.

### The startup link

Links made by a command end when the node restarts. `startup_link = "654321"`
names one node to link to without a command: about 5 seconds after the node
starts, and again whenever that link is lost, for example because the other
node restarted or Wi-Fi dropped.

- **It listens only** unless `startup_link_mode = "transceive"`.
- **Waits grow** while the other node cannot be reached: 15 s, then double, up
  to 5 minutes between attempts. A link that stays up for 5 minutes starts the
  waits over, and so does the node's own network coming back. Failed attempts
  are logged but not announced.
- **Your commands win.** Disconnecting that node (`*1`, `*76` or the web UI)
  stops it until the next restart. Linking to it again by command starts it
  again, in the mode you chose, until the next restart.
- `link_allowlist` applies: with it set, the startup link must be on it.
- Link only to a node whose owner is happy to have yours there all the time.
- **The node is rarely idle** with such a link, and updates and saving
  settings need an idle node. Disconnect it first; a restart brings it back.
  Automatic updates wait for as long as the link is up.

The web UI's status page and `/status.json` (`startup_link`) show it.

### The static node table

`nodes = "654321=192.0.2.10:4569, 654322=192.0.2.11"` maps node numbers to
addresses on the board itself, as ASL3's `[nodes]` stanza does. The board
consults it before DNS, for links in both directions: a `*3654321` goes
straight to 192.0.2.10:4569 with no DNS query, and an inbound link from
654321 must come from 192.0.2.10. It is meant for your own nodes on your own
LAN, so they link without NAT loopback; it is not a directory, and node
numbers still come from AllStarLink. Entries are IP addresses (IPv4 or IPv6,
`[v6]:port` with a port), not host names; at most 16. `link_allowlist`
still applies to nodes in the table. The board logs the table's node numbers
at start (`links: static node table (1 entry: 654321) first, then DNS under
nodes.allstarlink.org; ...`), never its addresses.

Without a table entry, a node behind the same router as the board is reached
through its public address, so the router must support NAT loopback
(hairpinning).

### Same NAT

When two nodes share a router, AllStarLink DNS gives the other node the
router's public address, the same address the registration server reports
for this board. What source address a hairpinned NEW arrives from depends on
the router: some rewrite it to the public address (then the normal check
passes), others deliver it from the caller's LAN address (or the router's).

With `allow_same_nat` on (the default), the board also accepts an inbound
node link when all of these hold: the board is registered and knows its
public address; the calling node resolves to exactly that address; and the
NEW comes from an RFC 1918 private or link-local address. Loopback, CGNAT
(100.64.0.0/10) and public sources never qualify, and a node that resolves
anywhere else gets the strict check. The board notes such links in the log
(`leg up ... (same NAT: the lookup gives this node's own public address)`).

The trade-off, plainly: with the rule on, **any host on your LAN can claim to
be any node registered at your public address** and link in. If you do not
trust every device on your LAN, set `allow_same_nat = "false"` and give
your other node a `nodes` entry with its LAN address instead.

Verified on one router (2026-11-30, see
[Heltec E290](platforms/heltec-e290.md#same-nat-and-nat-loopback)): it
rewrote hairpinned traffic to its public address, so the rule was not
needed there; the rule itself was exercised on hardware with a table entry
placing a node at the board's public address. Routers differ; one router's
behaviour is not a general answer.

`link_allowlist` is a safety rail for testing: with it set, a command to
link to any other node is refused (`node … not found (not in
link_allowlist)`) without a DNS query, and an inbound link from any other
node is rejected.

## Inbound node lists

`inbound_deny` and `inbound_allow` decide which nodes may link in, apart
from `link_allowlist` (which also limits outbound links and is meant for
testing). They are checked in this order, before any lookup:

1. `link_allowlist`, if set: a node not on it is rejected;
2. `inbound_deny`: a node on it is rejected, even if it is also on
   `inbound_allow`;
3. `inbound_allow`, if set: a node not on it is rejected.

A node that passes still needs its address to check out (lookup and
[same-NAT rule](#same-nat)). Neither list affects outbound links. The board
logs the lists at start, for example `auth: asl-public + asl-node (radio,
source IP checked, same-NAT rule on) + iaxclient; inbound node links:
link_allowlist unset, deny 123458, allow any; client accounts:
example-phone (commands), example-hotspot`. A link the lists refuse is
logged as `auth rejected from <address> user="radio": denied`.

The board uses the same `asl-node` plugin as `asterism-host`, whose
`[asl_node] allow` and `deny` are these lists.

If either list is unusable on the board (not node numbers), every inbound
node link is refused until it is fixed; the start line then says
`inbound node links: link_allowlist unset, ALL REFUSED (configuration
problem)`.

## Client accounts

Each MD5 IAX client (a phone app, a softphone, a hotspot, `aslcall`) gets
its own account: a `[[client]]` table in `firmware/secrets.toml`, after
every other setting.

```toml
[[client]]
username = "example-phone"
secret = "example-secret-not-real-0123456789"
may_command = "true"

[[client]]
username = "example-hotspot"
```

- **username**: 1 to 32 letters, digits, `.`, `_` or `-`; not `radio` or
  `allstar-public` (node links and web logins); each used once.
- **secret**: 24 to 128 printable ASCII characters, no spaces. There is no
  shared or default secret. Leave it out (or leave a short one) and run
  `provision` on a terminal: it offers to generate a random 32-character
  secret (192 bits) and writes it into that table in the file, mode 600.
  It never prints it: open the file in your editor and copy it into the
  client. Without a terminal `provision` refuses the account instead.
- **may_command**: `"true"` lets this client run DTMF link commands;
  default `false` (on `asterism-host` the default is `true`).

At most 8 accounts (`cl0` to `cl7` in NVS). An unknown username is
challenged like a known one, against a secret no client has, so a caller
cannot tell a wrong username from a wrong secret. The board logs the
usernames at start, never the secrets.

An account the board cannot use (a short secret, a bad username, a
username on two accounts, a username without a secret) is disabled: it is
challenged like an unknown username, so it cannot log in, and every other
account keeps working. For a username on two accounts both are disabled,
since which secret was meant is unknown.

**Revoking a client**: delete its table and run `provision`. The other
accounts keep their usernames, secrets and command rights; their slot
numbers may shift, which nothing depends on. Provisioning replaces the
whole NVS partition, so nothing of the revoked account stays behind. To
change a secret, delete its `secret` line and let `provision` generate a
new one.

MD5 challenge and response is weak against offline guessing by anyone who
captures a login, so long random secrets are the main defence: let
`provision` generate them.

### Earlier test-client keys

`test_client_user`, `test_client_secret` and `test_may_command` still
work: `provision` writes them as client account `cl0` (before the
`[[client]]` tables) and says so, and the firmware still reads a board
provisioned before accounts existed (`test_user`, `test_secret`,
`test_may_cmd` in NVS) as one more account. The rules are the new ones,
though: a test-client secret shorter than 24 characters, which used to be
only a warning, is now refused by `provision`, and on a board that still
holds one that client is disabled (the node and every other account carry
on) with `config: test client (test_user, test_secret) is disabled: its
secret is not 24 to 128 characters long; re-run `provision` with a secret
of at least 24 characters`. Move the client into a `[[client]]` table
without a secret and let `provision` generate one.

### When a setting is unusable

`provision` checks everything before writing, so this only happens with
NVS written another way. The board fails closed one item at a time rather
than going offline: it still starts, registers and serves every usable
client. Each problem is logged once at start, at warn level and without
the value (`W (…) asterism_platform_esp32: config: client account cl1 is
disabled: …`), the start line ends with `N configuration problem(s)`, the
60-second status line counts them (`config problems N`), and the core's
status snapshot carries the count (`config_problems`) for a status screen
or web page to show. Fix the setting and run `provision`.

### Failed logins

The core limits guessing from any one address, whatever the username:

- every NEW must first complete a call-token round trip, so the source
  address is real;
- at most 5 NEWs per address per 10 s pass the token check (one more
  every 2 s), and at most 10 calls may be waiting to authenticate at once;
- 5 failed MD5 logins (a wrong secret or an unknown username) from one
  IPv4 address, or one IPv6 /64, within 60 s block it for 60 s: its NEWs,
  even token requests, then get no reply at all.

So one address gets at most 5 guesses a minute (unit test
`md5_guesses_from_one_address_are_bounded`: 50 guesses in 10 minutes of
trying every 100 ms; scenario AUTH-01 against `asterism-host`).

- **IPv6 is limited per /64**, since one subscriber usually holds a whole
  /64 and could otherwise use a fresh address for every 5 guesses.
- **Blocks survive a full table.** The limiter remembers 64 sources; when
  it is full it forgets the least recently seen source that is *not*
  blocked, so 64 other addresses failing once do not clear an existing
  block. Only when every entry is blocked does the oldest block go.

The limit is still per source, not in total: an attacker with many IPv4
addresses or many /64s (a botnet) gets 5 guesses a minute from each.
Considered and not done:

- **A global failed-login budget** (slow every MD5 challenge once too many
  logins fail in total) would cap distributed guessing, but anyone could
  then slow or lock out every legitimate client by failing on purpose.
- **A per-username lockout** would let anyone who knows a username lock
  its owner out.

Long random secrets (`provision` generates 192-bit ones) make guessing
hopeless at these rates; that, not a lockout, is the defence.

## The secrets file

`firmware/secrets.toml` is gitignored. Create it from the example in your
own editor and keep it private:

```sh
cp firmware/secrets.toml.example firmware/secrets.toml
chmod 600 firmware/secrets.toml
$EDITOR firmware/secrets.toml
```

Lines are `key = "value"` or `key=value`; quotes are optional, `#` starts a
comment line. A bare value is taken as is, so a passphrase may contain `#`.

You do not need the file: `provision` asks for anything required that is
missing (the passphrase and node password with hidden input), with 4569 as
the default port, and then offers to save your answers to
`firmware/secrets.toml` with mode 600. Without a terminal (in a script) it
fails with a message naming the missing keys rather than waiting.

The prompts are tested on a pseudo-terminal on macOS and, in CI, on Linux
(`conformance/tests/selftest/test_provision_prompts.py`):
- Hidden answers are never echoed.
- The default port is taken on Enter.
- A saved file is mode 600 and reads back exactly, including a passphrase
  with spaces, `#`, quotes and non-ASCII letters.
- Declining the save writes nothing.
- Ctrl+C at any prompt leaves no file and no temporary directory behind.
- A file missing only the passphrase asks only for that.

A real terminal app was not driven by hand, and shell history is
untouched: the answers are typed at prompts, never on a command line.

## Provisioning

```sh
provision                       # from firmware/secrets.toml, asking for what is missing
provision --secrets other.toml  # another file
provision --port /dev/cu.usbmodem1101
```

`provision` builds an NVS partition image with ESP-IDF's NVS partition
generator (`esp_idf_nvs_partition_gen` 0.4.0) and writes it to the `nvs`
partition (offset 0x9000, 64 KiB, from `firmware/partitions.csv`) with
`espflash write-bin`, or `esptool write-flash` when espflash is not on the
PATH (`--flasher esptool|espflash` picks one; the MagTag needs
`provision --flasher esptool`). The app is not touched. The board restarts
and reads the new settings.

The generator comes from the Python that runs `provision.py` if it has it,
otherwise from the Python environment embuild installs with ESP-IDF in
`firmware/.embuild` (so in devenv, run `build-firmware` once first). Without
devenv or a build, for example to provision a release image, install the
pinned tools and run the script directly:

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-provision.txt
.venv/bin/python firmware/tools/provision.py [--secrets PATH] [--port P]
```

Both routes build the same image byte for byte.

The generated CSV and image hold your secrets. They are written to a private
temporary directory that is deleted when `provision` exits, also on errors
and Ctrl+C.

Re-provisioning replaces the whole NVS partition, including the Wi-Fi
driver's cached state; the board rebuilds that on its next connection.

## Update settings

Automatic updates are off by default; the web UI's Firmware page turns them on (it
writes `auto` in the NVS namespace `ota`, which also holds the last update
result). `provision` replaces the whole NVS partition, so re-provisioning
turns automatic updates off again. See [Updates](updates.md).

## Changing a setting

Edit `firmware/secrets.toml` and run `provision`, use the
[web UI](#the-web-ui), or change it over Bluetooth (below). No rebuild is
needed in any case.

## The web UI

The board serves a small web UI on port 80 of its address on your local
network (the address is in the boot log and on the E290's and MagTag's
screens): open
`http://<address>/` in a browser on the same network, or scan the QR code at
the bottom right of those screens with a phone on the same network. It is on by default;
`webui = "false"` turns it off.

**Change the admin password first.** The admin password starts as
`asterism`, the same on every board. Until you change it, every page shows a
warning, anyone on your network can change the node's settings, and
firmware updates stay unavailable. Log in, open **Password**, and
choose one of at least 8 characters.

| Page | Login | What it does |
|---|---|---|
| Status (`/`) | no, except to control links | Registration and the address AllStarLink saw, the node's LAN address and IAX2 port, links with their direction and mode and each link's jitter buffer (target delay; frames late, lost, concealed and dropped), and the node's counters. When the node started without some of its settings (disabled accounts, refused node lists) a notice says how many, with links to Settings and Accounts. While a firmware update or a Bluetooth onboarding window runs, a notice says the node is not taking new calls or links, and why. No secrets. It updates itself every few seconds while open. Logged in, with the admin password changed, it also links a node (listen only or two-way), disconnects one, or disconnects all |
| Settings | yes | The settings in the table above except client accounts (the Accounts page), `web_admin_password` (the Password page), `ota_url`, `ota_allow_older`, `button_gpio`, `volume`, `brightness`, `ble_boot_window` and the earlier test-client keys; plus automatic updates. Secrets (Wi-Fi passphrase, node password) are write-only: the page shows only whether each is set; leave a field empty to keep it. Also config export and import, and Restart |
| Password | yes | Change the admin password |
| Firmware | yes | The running version and app slot, the update in progress, install from a file (with progress), fetch the latest release, automatic updates on or off, and the unsigned-image override. While the admin password is the default only the version and state are shown. See [Updates](updates.md#the-web-uis-firmware-page) |

### Links and status for programs

An AI agent or a script controls a node with `nodectl`
(`firmware/tools/nodectl.py`, plain Python, no packages; see
[Controlling a node](agent-control.md)). It uses these requests, under the
same rules as the pages (local network only, login, CSRF token):

| Request | Login | What it does |
|---|---|---|
| `GET /status.json` | no | The status page's facts: `node`, `registration` (`registered`, `pending`, `failed`, `no-password`, ...), `links` (each with `name`, `kind`, `mode`, `receiving`, `sending`), `connecting`, `reachability` ([Networking](networking.md#is-the-node-reachable)), `port_mapping`, `usb_console` (ESP32-S3 boards: whether a computer is polling the USB console port and whether console output is waiting; readable when the console is not), `default_password`, `restart_needed` and more |
| `POST /links.json` | yes, and the default admin password changed | Form fields `csrf` (from any page after login), `action` (`monitor`, `transceive`, `disconnect` or `disconnect-all`) and `node` (4 to 6 digits). Answers `{"ok": true, "message": "..."}`, or `"ok": false` with the node's reason and status 400, 403, 409 or 503 |

A link command does what `*2`, `*3`, `*1` and `*76` do, so `link_allowlist`
applies. `ok` means the node accepted it; the link is up when it appears in
`links`.

### Saving and restarting

**Settings take effect after a restart.** The node reads its settings when
it starts, so after saving the page says so and offers **Restart now**
(about ten seconds without links). The admin password takes effect at once.
Saving writes to flash, which pauses the node for a moment, so **a save
(the admin password included) is refused while any call, link or call setup
is up**: the page says "Not saved: a call is up; save when the node is idle"
and nothing changes. A save is also refused, with the reason on the page,
while a firmware update is running (and, on boards with Bluetooth
onboarding, while a window is open): only one of them runs at a time. A
wrong Wi-Fi setting takes the board off your network. Fix it with `provision`
over USB, or over [Bluetooth](#bluetooth-onboarding) on a board that has a
way to open a window.

Settings are stored exactly as `provision` stores them (same NVS keys and
types), so the two agree. **`provision` rewrites the whole NVS partition**
and your secrets file is the source of truth: what is not in it (a client
account added in the web UI, a setting changed there, automatic updates
turned on) is gone afterwards. That is also how you revoke something for
certain. It never happens silently: `provision` first reads the board's
settings, compares them with what it is about to write, and names what
would be lost, never the values (client accounts by username):

```text
provision: on the board, not in your file: client account "example-tablet", echo_test
provision: changed (your file differs from the board): callsign
Write your file's settings and discard these? [y/N]
```

Answer `n` (the default) and nothing is written. `--yes` writes without
asking; without a terminal, `provision` refuses unless `--yes` is given.
To keep what is on the board, save it first and merge it into your file:

```sh
provision --export board-settings.toml
```

writes the board's non-secret settings in `secrets.toml` form (a new file,
mode 600). Secrets are not exported: the Wi-Fi passphrase and node password
are stored as text on the board but are left out on purpose, client
secrets likewise (each `[[client]]` table has a note where its secret goes),
and the admin password is only stored as a hash, so it cannot be read back
(it is carried over anyway, see below). The admin password is the
exception to "the file is the source of truth": with
`web_admin_password` in the secrets file, `provision` sets it; without it,
`provision` reads the board's NVS first and keeps the admin password the
board has (`provision: web UI admin password: kept (read from the board)`).
If it cannot read the board it stops rather than reset the password;
`--reset-admin-password` returns it to the default on purpose. `provision
--no-flash` cannot read a board, so its image has the default unless the
secrets file sets one.

### The admin password record

There is one stored form of the admin password and one policy, used by the
web UI, `provision` and any other way of setting it:

- **Policy**: 8 to 128 characters, one line, and not the default
  (`asterism`).
- **Stored**: NVS namespace `asterism`, key `webui_admin`, type string, the
  record `pbkdf2-sha256$<iterations>$<salt>$<hash>`: PBKDF2-HMAC-SHA256 of
  the UTF-8 password, iterations in decimal (20000, or fewer on a board whose
  hash is slow, see [Security](security.md)), a random 16-byte
  salt and the 32-byte result, both in lowercase hex. No record means the
  default password.
- **Made by** `asterism_plugin_webui::password::set_admin_password(plaintext,
  salt, kdf)` (which applies the policy, then hashes once) in Rust, and `admin_record` /
  `admin_policy_problem` in `provision.py`. A shared test vector
  (`example-admin-pass-42`, salt `00 01 … 0f`) checks both give the same
  record.

**Export and import.** *Download the settings* saves a JSON file with every
setting except the secrets; *Import* takes such a file back and leaves the
stored secrets as they are. The file names its format and schema version
(`"format": "asterism-config"`, `"version": 1`); a file of another version,
or one with a secret or an unknown key in it, is refused.
Client accounts are not in the export (they hold secrets). The export also
carries `ota_auto_update`, the automatic-update setting, which is not an NVS
key here: the web UI sets it through the update service, which refuses it
while the admin password is the default, and it applies at once (every
other setting applies at the next restart). The node lists
(`link_allowlist`, `inbound_allow`, `inbound_deny`), the startup link and
`announce_mode` are checked with the same code the board uses at start
(`asterism-device-config`, `Audience::parse`).

```json
{
  "format": "asterism-config",
  "version": 1,
  "settings": {
    "wifi_ssid": "example-network",
    "node_number": "123456",
    "allow_same_nat": true,
    "webui": true
  }
}
```

How it is protected (details in [Security](security.md#the-web-ui)): it
answers only requests from private (RFC 1918) and link-local addresses, so a
port forward exposes nothing (never forward it anyway; see
[Networking](networking.md)); plain HTTP on the LAN; the admin password is
stored as a salted PBKDF2-HMAC-SHA256 hash; sessions use an `HttpOnly`,
`SameSite=Strict` cookie and every form carries a CSRF token; five wrong
passwords pause logins from that device for 10 minutes. HTTPS is a possible
later option for boards with the resources for it.

Screenshots (`asterism-host`, example data, phone width):

<p>
  <img src="images/webui/status-light.png" width="260" alt="Web UI status page in light appearance: the default-password warning, node 123456 not registered, one outgoing transceive node link to 654321 shown as Idle, and the node's counters.">
  <img src="images/webui/settings-dark.png" width="260" alt="Web UI settings page in dark appearance: Wi-Fi, Node, Links, Announcements and Device sections, with secrets shown only as Set or Not set.">
</p>

All of them, light and dark, are in [images/webui](images/webui/).

### The Accounts page

**Accounts** lists the [client accounts](#client-accounts) (`cl0` to `cl7`,
and the test client of earlier provisioning if there is one): each with its
username, whether it may run DTMF commands, and whether its secret is set
(never the secret). An account the board disables (no secret, a bad
username or secret, a duplicate) is marked **Disabled** with the reason.

- **Add an account**: a username and either a random 32-character secret
  made on the board, shown **once** on the next page with a Copy button
  ("it will not be shown again"), or a secret you type (24 to 128
  printable characters, no spaces), which is never shown back. At most 8.
- **Allow / Stop DTMF commands** for an account.
- **Revoke**: after a confirmation, the account's keys are erased.

Every account change is stored at once and **takes effect when the node
restarts** (the page offers Restart now): the node builds its client list
when it starts. Until then a revoked client can still log in, and a
connected one stays connected; dropping it at once would need the running
node to reload its accounts, which it does not do today.

## Bluetooth onboarding

The E290, generic and Nanit builds can take their settings over Bluetooth
LE; the MagTag has none and is set up over USB. The full
profile, the pairing rules and their limits are in
[Bluetooth LE onboarding](ble-onboarding.md); in short:

- **A new or erased board** advertises from boot until it is set up.
- **A configured board** listens only after a 3-second press on its button
  (E290: GPIO21; Nanit: the top button, GPIO0; generic: `button_gpio`),
  for 5 minutes, or for 5 minutes
  after every power-on with `ble_boot_window = "true"`. A press while a
  call or link is up is refused (logged): windows open only on an idle
  node, and **while a window is open the node refuses new calls and
  links**. Outside a window Bluetooth is off and holds no memory.
- **Pairing**: the E290 built with `--features display` shows a 6-digit
  passkey on its screen, and the Nanit scrolls it on its clock
  (`PAIr 123456`), to type into the client. Other builds accept a client
  only after a button press, which is weaker (see
  [Security](security.md#bluetooth-onboarding)).
- **Clients**: the [setup page](setup/index.html) (Chrome or Edge with Web
  Bluetooth; not Safari, so not iPhone or iPad) and
  `firmware/tools/ble_onboard.py`.
- **What can be set**: `wifi_ssid`, `wifi_pass`, `node_number`,
  `node_password`, `iax_port`, `callsign`, `web_admin_password`,
  `link_allowlist`, `nodes`, `dns_domain`, `allow_same_nat`,
  `ble_boot_window`, and on the generic build `status_led_gpio` and
  `button_gpio`. The test client, client accounts, inbound lists,
  startup link, port mapping, statpost, announcement, mesh, web UI and update
  settings, `volume`, `brightness` and `echo_test` stay USB-only
  (or the web UI, for the settings it shows). `web_admin_password` follows
  the web UI's policy and is stored as [its salted
  record](#the-admin-password-record), never as text; it cannot be cleared
  back to the default over Bluetooth.
- The board checks the whole resulting configuration with the same rules as
  `provision` (both are run against one set of test cases) and stores
  nothing unless it passes; then it restarts and opens a 5-minute window so
  the client can read whether Wi-Fi joined and registration worked.

Settings written over Bluetooth go into the same NVS keys as `provision`'s.
A later `provision` replaces the whole partition, Bluetooth-written settings
included.

## Checking an image is credential-free

`build-firmware` ends by searching the built ELF, the flashable app image and
the bootloader for the values of `wifi_ssid`, `wifi_pass`, `node_password`,
`test_client_secret`, `web_admin_password`, `mesh_key`, `tts_key` and every `[[client]]` secret from
`firmware/secrets.toml` (`firmware/tools/check_image_secrets.py`). It fails
the build if any is found, and prints key names only (`client 2 secret` for
the second table).

## Announcements

The node tells you what it did, as audio:

| When | No phrase bank (the default) | With a phrase bank you built |
|---|---|---|
| `*70` | The node links in CW, as in the link list: `T1998 R1999`, or `NIL` | "node 1 2 3 4 5 6, linked to, node 1 9 9 8 transceive, node 1 9 9 9 monitor" or "… no links" |
| A node link comes up (either side placed it) | Two rising tones, then the node number in CW | "node 1 9 9 8 connected" |
| A node link goes down | Two falling tones, then the node number in CW | "node 1 9 9 8 disconnected" |
| A link we placed fails, or `*2`/`*3` names a node that cannot be found | Three short low beeps, then the node number in CW | "node 1 9 9 8 connection failed" |

CW is 20 WPM at 800 Hz; tones and CW are 12 dB below full scale.
Announcements wait until nobody has been talking for 1 s and stop at once
if anyone keys up while one plays (the rest is dropped, never talked over);
one that has waited 15 s is dropped as stale; at most 10 start a minute and
4 wait at once. The TEXT telemetry ASL3 nodes expect (`T … CONNECTED`, link
lists) is sent either way.

Who hears them (`announce_mode`, or `audience` on the host):

- **`local`** (default): a command's result goes only to the leg that sent
  the command; a link change goes to the clients connected directly to this
  node (and a radio, when there is one). Linked nodes hear nothing.
- **`all`**: every transceive leg hears every announcement, node links
  included, as a traditional ASL3 node plays its telemetry.

`announce = false` turns them off. Speech needs a *phrase bank*: a file of
recorded words (format in `crates/asterism-plugin-announce/src/bank.rs`, word
list in `crates/asterism-plugin-announce/phrases.txt`). Asterism ships none;
you build one from the AllStarLink sounds on your own ASL3 node
(`build-phrases`): see
[Announcements](announcements.md). On the host point `phrase_bank` at it.
The boards (not the MagTag) read it from a raw 256 KiB flash partition
labelled `phrases` (offset 0x620000), memory-mapped so the clips stay out of RAM; write it with
`flash-phrases <bank>` (see [Installation](installation.md) for the route
without devenv) and remove it with `flash-phrases --erase`. Firmware images
never touch that partition, so it is erased on a new board and a bank
survives updates. The boot log says which: `announcements: on, audience
local, phrase bank in flash partition `phrases`: version 1, 18 clips, …
bytes, CRC ok` or `… tones and CW (`phrases` holds no valid phrase bank: no
phrase bank here (bad magic))`. A missing or damaged bank, or one without a
word an announcement needs, means tones and CW for that announcement, never
a mix.

Known limit: a status report names node links only. Clients (phone apps,
web logins) are left out of both the spoken and the CW status, because the
word list cannot say callsigns.

## asterism-host (laptop) settings

The host build (`crates/asterism-platform-host`, used for development and
the conformance harness) reads a TOML file instead of NVS. The link-related
keys:

| Key | Default | Meaning |
|---|---|---|
| `auth` | `"none"` | List of plugins: `"iaxclient"`, `"asl-public"`, `"asl-node"` (inbound node links) |
| `lookup` | `"static"` | `"dns"` adds AllStarLink DNS after the `[nodes]` table |
| `dns_domain` | `nodes.allstarlink.org` | Zone for `lookup = "dns"` |
| `[nodes]` | empty | `<node> = "host:port"` (port defaults to 4569), consulted first |
| `startup_link`, `startup_link_mode` | unset, `"monitor"` | [The startup link](#the-startup-link), as on the board |
| `[asl_node] enforce_source_ip` | `true` | Reject inbound links whose source IP is not the node's |
| `[asl_node] allow_same_nat` | `true` | The [same-NAT rule](#same-nat), with `public_ip` as this node's public address |
| `[asl_node] public_ip` | unset | This node's public address (the host does not register with the real service, so it is a setting); without it the same-NAT rule never applies |
| `[asl_node] allow` | unset | Only these node numbers may link in |
| `[asl_node] deny` | `[]` | These may never link in |
| `[[client]] may_command` | `true` | That client may run DTMF commands (the board's default is `false`) |
| `[announce] enabled` | `true` | [Announcements](#announcements) (in builds with the `announce` feature, the default) |
| `[announce] audience` | `"local"` | `"local"` or `"all"`, as `announce_mode` above |
| `[announce] phrase_bank` | unset | A phrase bank file; unset, unreadable or invalid: tones and CW |
| `[webui] enable` | `false` | Serve the [web UI](#the-web-ui) (the board's pages) on a TCP port of its own |
| `[webui] bind`, `port` | `127.0.0.1`, `8080` | Where it listens |
| `[webui] allow_loopback` | `true` | Also answer `127.0.0.1` (a board never does) |
| `[webui] import` | unset | A config export to fill the in-memory device settings from |
| `[webui] ota_public_key` | unset | 64 hex digits: the Ed25519 key the Firmware page's update stand-in accepts packages from (board id `asterism-host`). The stand-in runs the real checks and installs nothing |

On the host, the device settings in the web UI (Wi-Fi, node password, ...)
are kept in memory and never applied: they exist so the pages can be tried
in a browser and by the conformance harness (`WEB-01` to `WEB-04`) without a
board. The admin password is the default at every start, and Restart is not
offered.

See `crates/asterism-platform-host/example.toml` and [Plugins](plugins.md).

### Registration mock (host only, tests)

The host never registers with the AllStarLink registration service. For
the conformance scenarios REG-01 and REG-02 it can register with a local
mock of it (`conformance/asterism_conformance/regmock.py`):

```toml
[registration_mock]
url = "http://127.0.0.1:8080/"            # http:// to a loopback IP and port only
password = "fake-node-password-for-tests"  # obviously fake; never logged
insecure_plain_http = true                 # required: plain HTTP, tests only
# timeout_ms = 15000         # deadline per attempt (the board's)
# backoff_initial_ms = 5000  # first retry delay (the board's)
# backoff_max_ms = 300000    # longest retry delay (the board's)
```

Without `insecure_plain_http = true`, with `https://`, a host name or a
non-loopback address the host refuses to start. When it is set the host
logs a warning at start, then one line per attempt (start time, duration,
outcome, next attempt; never the password or the request body), and the
`--control` `status` reply gains a `registration` object. The request body,
reply parsing and retry timing are the board's
(`asterism-plugin-reg-asl-http`). Firmware has no such section: it
registers only with `https://register.allstarlink.org/`, certificates
checked against ESP-IDF's CA bundle.

### Statpost to a local receiver (host only, tests)

The host never reports to the AllStarLink stats service. For the
conformance scenarios STP-01 to STP-03 it can report to a local receiver
(`conformance/asterism_conformance/statpost_receiver.py`):

```toml
[statpost]
url = "http://127.0.0.1:4680/uhandler"   # http:// to a loopback IP and port only
# interval_secs = 60                     # 30 to 600, as on the board
```

With `https://`, a host name or a non-loopback address the host refuses to
start. As on the board, it reports only while registered, which on the host
means `[registration_mock]` reports success; without that section nothing
is ever sent, and the host says so at start. The reports and their schedule
are the board's (`asterism-plugin-statpost`), the time comes from the
host's clock, and keyed reports come from the simulated radio's receiver
(`[radio]`). The log has one line per report sent and its HTTP status.

### Simulated radio (host only, tests)

`[radio]` puts a simulated radio port on the host's bridge, for the
conformance scenarios TOT-01, ID-01 and DTM-01 and for trying the radio
port's behaviour ([Radio](radio.md#the-radio-port-asterism-radio)). No host
build drives a real radio, and no board has these settings yet.

```toml
[radio]
port = "sim"                  # the only port on the host
callsign = "N0CALL"           # sent as the CW ID; unset: nothing is transmitted
# timeout_ms = 180000         # timeout timer (ASL3 totime), 10 s to 30 min
# hang_ms = 500               # PTT held after the last audio
# id_interval_ms = 540000     # longest time from transmitting to the next ID, 60 to 600 s
# polite_id_ms = 30000        # polite ID window (ASL3 politeid)
# rf_commands = false         # decoded DTMF may run link commands
# mute_dtmf = true            # keep DTMF off the links
# half_duplex = true          # never key up while someone is on the channel
```

A setting out of range stops the host at start. With `--control`, the
`status` reply gains a `radio` object, radio events are printed as `event
radio ...`, and the commands `radio status`, `radio rx-file <path>`,
`radio rx-tone <hz>[+<hz>] <ms> <dBFS>`, `radio dump-tx <path>`,
`radio clear-tx` and `talk <ms>` (a test leg sends a tone into the bridge)
drive the simulated port (`crates/asterism-platform-host/src/control.rs`).
`--sim-clock` (with `--control`) stops the node's clock: it moves only on
`advance <ms>`, as fast as the machine runs, so minutes of radio time pass
in a second. IAX2 peers cannot talk to a host with a stopped clock; use it
for the simulated radio only.

## Planned

- **Onboarding from Pocket Shack** (a native app, for iPhone users) over the
  Bluetooth profile above.
- **HTTPS** for the web UI on boards with the resources for it.
