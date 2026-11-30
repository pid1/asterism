# Configuration

The firmware image holds no credentials and no node settings, so the same
image works for everyone. Each board keeps its settings in its own flash, in
the NVS partition (namespace `asterism`), and reads them at boot. You put them
there at flash time with `flash` (which ends by provisioning) or later with
`provision` alone. Onboarding from Pocket Shack over Bluetooth and a LAN web
page are planned; until then, provisioning over USB is the only way.

## Security today: read this

**NVS is not encrypted yet.** Anyone with physical access to the board can
read the Wi-Fi passphrase and the node password back out of its flash with
standard ESP32 tools. Flash encryption, NVS encryption and Secure Boot are
planned for release builds; development builds have none of them. Do not
give away, sell or leave unattended a board that holds credentials you care
about without erasing it first (`espflash erase-flash`).

The node password and Wi-Fi passphrase are never printed by the firmware, by
`provision` or by `build-firmware`.

## The settings

| Key in `secrets.toml` | Key in NVS | Required | What it is |
|---|---|---|---|
| `wifi_ssid` | `wifi_ssid` | yes | Wi-Fi network name (2.4 GHz) |
| `wifi_pass` | `wifi_pass` | yes | Wi-Fi passphrase, 8 to 64 characters; `""` for an open network |
| `node_number` | `node_number` | yes | Your AllStarLink node number |
| `node_password` | `node_password` | no | The node's password from the AllStarLink portal. Without it the node runs unregistered |
| `iax_port` | `iax_port` (u16) | no | IAX2 UDP port, default 4569. Must match the port on the node's server record in the portal |
| `callsign` | `callsign` | no | Your callsign (stored; not used yet) |
| `test_client_user` | `test_user` | no | Username of one MD5 IAX client, for LAN testing |
| `test_client_secret` | `test_secret` | no | That client's secret (at least 24 random characters) |
| `test_may_command` | `test_may_cmd` (u8) | no | `true` lets the test client run DTMF link commands (`*1`, `*2`, `*3`, `*70`, `*76`). Default `false` |
| `link_allowlist` | `link_allow` | no | Comma-separated node numbers. When set, the node links out only to these nodes and accepts inbound node links only from them. Unset: no restriction |
| `echo_test` | `echo_test` (u8) | no | `true` adds an echo leg: a single caller hears itself 1 s after it stops talking. Testing only |
| `status_led_gpio` | `status_led_gpio` (u8) | no | Generic ESP32-S3 build only: the GPIO of a plain status LED (lit when high), which then blinks once a second. One of 1, 2, 4 to 18, 21, 38 to 42, 47, 48. Unset: no LED, no GPIO touched. The E290 build ignores it (its LED is fixed) |

NVS keys are limited to 15 characters, hence the shorter names for the test
client and the link settings. `provision` refuses a `link_allowlist` that is
not a list of node numbers, and a `test_client_user` of `radio` or
`allstar-public` (those usernames belong to node links and web logins); the
firmware refuses to start with either rather than run without the
restriction.

What the node does with them:

- **No Wi-Fi settings** (a freshly flashed or erased board): it logs
  `config: not provisioned (no Wi-Fi settings in NVS); run `flash` or
  `provision`` and idles, blinking its LED.
- **No node number**: it logs that and idles.
- **No node password**: it joins Wi-Fi and runs, but logs `registration: no
  node_password in NVS; node … runs UNREGISTERED` and never contacts the
  registration server. It still answers calls on your LAN.
- **With a node password**: it registers with `register.allstarlink.org` over
  HTTPS (certificate checked against ESP-IDF's CA bundle) and logs the
  address and port the server sees.

Inbound calls are accepted from:

- AllStarLink web-transceiver style logins (`allstar-public`, checked with
  AllStarLink's validation service);
- other AllStarLink nodes linking in (`asl-node`, IAX2 user `radio`): the
  caller's node number must resolve in AllStarLink DNS to the IP address the
  call comes from (the port is not compared), and be in `link_allowlist` if
  that is set;
- the test client, when configured.

Everything else is rejected.

## Node links and DNS commands

The node looks node numbers up in AllStarLink DNS: the TXT record of
`<node>.nodes.allstarlink.org`, which carries the node's IP address and IAX2
port. The query runs on its own low-priority thread, sent over UDP to the DNS
server the board got from DHCP; answers are cached for the record's TTL
(clamped to 30 s to 1 h; "no such node" for 60 s, a failed query for 10 s; at
most 32 nodes). The node thread never waits for DNS.

Links are placed by DTMF commands from a leg allowed to command. On the
board that is the test client with `test_may_command = "true"`; web logins
and node links may not command.

| DTMF | Command |
|---|---|
| `*3<node>` | Link to a node, transceive |
| `*2<node>` | Link to a node, monitor only (we hear it; it hears nothing from us) |
| `*1<node>` | Disconnect that link |
| `*70` | Status: one line of text in the log (no speech yet) |
| `*76` | Disconnect all node links |

A node number ends after 6 digits, or after a 1.5 s pause once it has at
least 4; `#` or a 3 s pause cancels. The board logs each command and its
result (`command *3123456 from leg…: connecting 123456 at …`), and the
60-second status lines list every link with its direction, mode and the
other node's own link list.

There is no static node table on the board yet (planned): a node must be in
AllStarLink DNS to be linked, in either direction. Nodes behind the same
router as the board are reached through their public address, so the router
must support NAT loopback (hairpinning).

`link_allowlist` is a safety rail for testing: with it set, a command to
link to any other node is refused (`node … not found (not in
link_allowlist)`) without a DNS query, and an inbound link from any other
node is rejected.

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

## Provisioning

```sh
provision                       # from firmware/secrets.toml, asking for what is missing
provision --secrets other.toml  # another file
provision --port /dev/cu.usbmodem1101
```

`provision` builds an NVS partition image with ESP-IDF's NVS partition
generator (`esp_idf_nvs_partition_gen` 0.1.9) and writes it to the `nvs`
partition (offset 0x9000, 64 KiB, from `firmware/partitions.csv`) with
`espflash write-bin`, or `esptool write-flash` when espflash is not on the
PATH (`--flasher esptool|espflash` picks one). The app is not touched. The
board restarts and reads the new settings.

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

## Changing a setting

Edit `firmware/secrets.toml` and run `provision`. No rebuild is needed.

## Checking an image is credential-free

`build-firmware` ends by searching the built ELF, the flashable app image and
the bootloader for the values of `wifi_ssid`, `wifi_pass`, `node_password`
and `test_client_secret` from `firmware/secrets.toml`
(`firmware/tools/check_image_secrets.py`). It fails the build if any is
found, and prints key names only.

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
| `[asl_node] enforce_source_ip` | `true` | Reject inbound links whose source IP is not the node's |
| `[asl_node] allow` | unset | Only these node numbers may link in |
| `[asl_node] deny` | `[]` | These may never link in |
| `[[client]] may_command` | `true` | That client may run DTMF commands |

See `crates/asterism-platform-host/example.toml` and [Plugins](plugins.md).

## Planned

- **Onboarding from Pocket Shack over Bluetooth**: Wi-Fi, callsign, node
  number and node password, written to NVS.
- **Encrypted NVS, flash encryption and Secure Boot** for release builds.
- **A LAN-only web page** for later changes, behind an admin password.
- **Export and import** of the configuration as JSON, without secrets.
- **A static node table and a DNS domain setting** on the board (the host
  has both).
- **Speech for `*70`** and link announcements.
