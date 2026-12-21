# Installing Asterism: instructions for an AI agent

You are an AI coding agent helping a person put Asterism on their ESP32-S3
board (or an Adafruit MagTag, an ESP32-S2) and bring it up as their AllStarLink node. Follow these steps in order.
Each step has a command and the result that proves it worked; do not go on
until you see that result. If a step fails, use the troubleshooting table at
the end, then tell the person plainly what failed.

## Rules for you (read first)

**Secrets.** The Wi-Fi passphrase and the node password are the person's
secrets.

- Never ask the person to type or paste them into this chat.
- Never print, echo, log, `cat`, `grep` for the value of, or read back
  `firmware/secrets.toml`'s values. You may check that the file exists, its
  permissions, and which keys are present, by printing key names only:

  ```sh
  ls -l firmware/secrets.toml
  sed -n 's/^[[:space:]]*\([a-z_]*\)[[:space:]]*=.*/\1/p' firmware/secrets.toml
  ```

- The person enters secrets in one of two ways, both outside this chat:
  1. they create `firmware/secrets.toml` from `firmware/secrets.toml.example`
     in their own editor (step 7), or
  2. they run `provision` in their own terminal, where the passphrase and
     password prompts are hidden (step 9).
- Never commit `firmware/secrets.toml` (it is gitignored; keep it that way).

**Other people's nodes.** Never connect this node to another node, link to
one, or key one up as a test, unless the person names a node as their own
and asks for a link test; then set `link_allowlist` to that node first
(step 15). Test only with the person's own clients and nodes.

**The person's AllStarLink account.** Never change node settings in the
AllStarLink portal, and never turn on statpost, without asking first.

**Security level.** Tell the person this once, before flashing: the settings
are stored in the board's flash unencrypted. Anyone with physical access to
the board can read the Wi-Fi passphrase and node password back. Encrypting
them is possible but permanent, and needs a build of your own
([Security](security.md#hardening)): don't do it unless the person asks, and
never burn eFuses yourself.

**What exists today.** The steps below build from source. Releases
([latest](https://github.com/pid1/asterism/releases/latest)) carry a
generic ESP32-S3 image that can be flashed without the Rust toolchain
([Release image instead of a build](#release-image-instead-of-a-build));
it has run on an E290, not yet on a plain ESP32-S3 dev kit. The E290, generic and Nanit builds also
take settings over Bluetooth LE ([profile](ble-onboarding.md)); the MagTag
has no Bluetooth. That is verified on the E290 built with its screen
(`--features display`) and the reference client, not yet with the setup
page in Chrome or on boards that pair by button press: use USB
provisioning (the steps below) unless the person asks for Bluetooth, and
then say which of those is untested. The passkey shows on the E290's screen
(display build) or scrolls on the Nanit's clock; the person needs it in
view before connecting: there are about 25 seconds to type it. Other builds
pair by button press. A native onboarding app is planned, not available.

**Bluetooth onboarding, if used.** Never type, paste or relay the person's
Wi-Fi passphrase or node password into a Bluetooth client yourself: the
person enters them in the setup page or at the prompts of
`firmware/tools/ble_onboard.py` (which reads a secrets file or prompts; it
takes no secrets on the command line). The passkey on the E290's screen or
the Nanit's clock is read and typed by the person, not by you. On a board
that pairs by button press, tell the person that pairing there is weaker
against someone in radio range
([Security](security.md#bluetooth-onboarding)).

## 1. Check the computer

```sh
uname -s
```

Result: `Darwin` (macOS) or `Linux`. Windows is not supported (WSL2 is
untested).

## 2. Install Nix and devenv (if missing)

```sh
nix --version || echo "no nix"
devenv version || echo "no devenv"
```

If `nix` is "not found" but `/nix` exists, Nix is installed and only your
shell's PATH lacks it (common in an agent's non-login shell). Load it and
check again:

```sh
. /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.sh
nix --version && devenv version
```

If Nix is really missing, ask the person to install it (it needs their password for
sudo, so they run it themselves): `sh <(curl -L https://nixos.org/nix/install)`,
then open a new terminal. If devenv is missing:
`nix profile install nixpkgs#devenv`.

Result: both commands print a version.

## 3. Get the code

```sh
git clone https://github.com/pid1/asterism && cd asterism
```

Run every later command from this directory.

## 4. Identify the board and its serial port

Ask the person which board they have, and check it against
[docs/platforms/](platforms/). **Use only a board that has a firmware crate
there.** Today there are four, and `<board>` below is one of:

- `e290`: the Heltec Vision Master E290 (crate `asterism-e290`), verified on
  hardware;
- `generic`: any other ESP32-S3 board with **16 MB of flash and 8 MB of
  octal PSRAM**, such as an ESP32-S3-WROOM-1-N16R8 module or an N16R8
  DevKitC-class board (crate `asterism-esp32s3-generic`). This build has
  run on E290 hardware, **not yet on a plain dev kit**: tell the person so
  before flashing;
- `nanit`: the Nanit Light & Sound night light (crate `asterism-nanit`);
- `magtag`: the Adafruit MagTag, an ESP32-S2 with 4 MB of flash and no
  Bluetooth (crate `asterism-magtag`).

For `nanit` and `magtag`, first follow the Installing section of the
board's page ([Nanit](platforms/nanit-light-and-sound.md#installing),
[MagTag](platforms/adafruit-magtag.md#installing)): the person backs up the
stock flash and puts the board in ROM download mode. The MagTag is flashed
with esptool: at step 9 use `flash magtag --no-provision`, then
`provision --flasher esptool` once it has restarted.

Never flash a board's build onto another board, or the generic build onto a
board with quad PSRAM (N8R2, N16R2), no PSRAM, or less than 16 MB of flash:
the generic image restarts in a loop on those. If the board is none of
these, stop and tell the person. With the board connected, `devenv shell -- espflash
board-info` shows its flash size and features; for `generic` you need 16 MB
of flash and 8 MB of embedded PSRAM. On a DevKitC, use the port labelled
USB (the ESP32-S3's own USB), not UART: the log only appears there.

The board must be plugged in with a USB-C **data** cable (a charge-only cable
shows no port).

```sh
ls /dev/cu.usbmodem* 2>/dev/null || ls /dev/ttyACM* 2>/dev/null
```

Result: one port, such as `/dev/cu.usbmodem1101` (macOS) or `/dev/ttyACM0`
(Linux). No port: try another cable or USB socket. Several: ask the person
which is the board and `export ESPFLASH_PORT=<that port>`.

## 5. Enter the development shell and install the Xtensa toolchain

```sh
devenv shell -- esp-setup
```

Result: ends with `✓ Xtensa toolchain installed`. The first `devenv shell`
also installs the pinned Rust; that is expected.

Run the later commands as `devenv shell -- <command>` (or inside one
`devenv shell`).

## 6. What the person must have ready

Ask the person to confirm (not to tell you the secrets):

- an AllStarLink account with a **node number**, a **server record** for that
  node in the portal, and the **IAX port** on that server record (4569 unless
  they changed it);
- the node's **password** from the portal;
- a **2.4 GHz Wi-Fi** network name and passphrase;
- for calls from the internet: a **UDP port forward** on their router to the
  board's address, on the IAX port. Without it the node still registers and
  callers on the same LAN can connect, but calls from outside cannot reach it.

The node number and port are not secrets; you may ask for them in chat.

## 7. The settings file

Ask the person to create the settings file **in their own editor**:

```sh
cp firmware/secrets.toml.example firmware/secrets.toml
chmod 600 firmware/secrets.toml
```

and then to fill in `wifi_ssid`, `wifi_pass`, `node_number`, `iax_port` and
`node_password` themselves (uncomment `node_password`). Ask them to choose a
`web_admin_password` there too, of at least 8 characters: it protects the
node's web page, and controlling links from an agent stays locked until it is
set. Alternatively they
can skip this and answer hidden prompts in their own terminal at step 9.

Check, printing key names only:

```sh
ls -l firmware/secrets.toml
sed -n 's/^[[:space:]]*\([a-z_]*\)[[:space:]]*=.*/\1/p' firmware/secrets.toml
devenv shell -- python firmware/tools/provision.py --check < /dev/null
```

Result: mode `-rw-------`; keys include `wifi_ssid`, `wifi_pass`,
`node_number` (and `node_password` to register); `--check` prints nothing
after devenv's banner and exits 0. If it says `missing ...`, the person adds those keys.

## 8. Build

```sh
devenv shell -- build-firmware <board>
```

Result: ends with `secrets check self-test: passed: ...` and `✓
firmware/target/...`; with a secrets file, also `secrets check: passed: ...
absent from asterism-<crate>, ...`. The first
build takes 10 to 20 minutes (it downloads and builds ESP-IDF). The secrets
check proves the image holds no credentials; if it says `FAILED`, stop and
report it.

## 9. Flash and provision

```sh
devenv shell -- flash <board>
```

Result: espflash prints `Flashing has completed!`, then `Binary successfully
written to flash!` and `provision: done.` If `firmware/secrets.toml` is
complete, nothing is asked. If values are missing, `flash` cannot ask from
your non-interactive shell and stops with `missing ... and no terminal to
ask on`: ask the person to run `devenv shell -- provision` in their own
terminal (prompts are hidden for the passphrase and password), then continue.

## 10. Verify from the serial console

```sh
devenv shell -- monitor --reset --seconds 40 --log /tmp/asterism-boot.log
```

`--reset` restarts the board through espflash so the log starts at boot.
On the MagTag it cannot restart the S2: leave out `--reset` and ask the
person to press Reset once the monitor is running.
Use `monitor`, not `espflash monitor` (on macOS the latter leaves the chip
in download mode). Then look for these lines (they never contain secrets):

```sh
grep -E "config \(from NVS\)|Wi-Fi: connected|UDP bound|registration:" /tmp/asterism-boot.log
```

Result, in order:

1. `config (from NVS): DeviceConfig { wifi_ssid: "set", wifi_pass: "set", node_number: Some("…"), node_password: "set", iax_port: … }`
2. `Wi-Fi: connected, IP <board address> …`: note the board's LAN address.
3. `node <number>: UDP bound on 0.0.0.0:<port>`
4. `registration: registered node <number>; server sees <public IP>:<port> refresh … s`

The public IP is the person's router's. The port should equal the IAX port
on the portal's server record. If line 4 says `no node_password ... runs
UNREGISTERED`, the password is missing (step 7). If it says
`registration: failed (...)`, see the table below.

## 11. Verify the DNS record

A few minutes after step 10:

```sh
dig +short TXT <node number>.nodes.allstarlink.org
```

Result: a record like `"NN=<node>" "IP=<public IP>" "PT=<port>"` whose IP and
port match step 10's `server sees`.

## 12. Port forward (for calls from the internet)

If the person wants internet callers, they forward UDP `<port>` on their
router to the board's LAN address from step 10 (a DHCP reservation keeps the
address stable). You cannot check this from inside their network; say so.

## 13. First test connection

Calls from AllStarLink web-transceiver style apps (for example Pocket Shack
signed in to the person's AllStarLink account) to the node number are
accepted after AllStarLink's token check. Ask the person to call their node
from such an app, then:

```sh
devenv shell -- monitor --seconds 60 --log /tmp/asterism-call.log
grep -E "leg up|leg down|keyed|auth rejected|validated|refused" /tmp/asterism-call.log
```

Result: `callsign "<CALL>" validated` and `leg up ... user="allstar-public"`.

For a LAN-only test without an AllStarLink app, the person can add a client
account (a `[[client]]` table with a `username` and no `secret`, at the end
of `firmware/secrets.toml`) and `echo_test = "true"`, and run `provision` in
a terminal, which offers to generate the secret and saves it in the file
without showing it (the person copies it into the client from there);
then an MD5 IAX client (a softphone) on the LAN that dials the node number
hears its own audio back 1 s after it stops talking. Turn `echo_test` off
again afterwards.

## 14. Control the node over the network

With the node up, you no longer need the USB cable to run it. If the person
set no `web_admin_password` in step 7, ask them to open
`http://<board address>/password` in a browser, log in with `asterism` and
choose their own. Then follow [agent-control.md](agent-control.md): it covers
status, links, settings and restarts, and how the person logs in without the
password passing through this chat.

Result: `python3 firmware/tools/nodectl.py status --host <board address>`
prints the node number and `registered`, with no warning about the default
password.

## 15. Optional: a link to the person's own other node

Only if the person asks for it and names a node number that is theirs. Ask
them to add to `firmware/secrets.toml` in their editor (these are not
secrets, so you may also add them yourself):

```toml
link_allowlist = "<their other node>"
```

plus a client account (step 13) with `may_command = "true"` in its
`[[client]]` table, then run `devenv shell -- provision`. From that
client, the DTMF digits `*3<their other node>` link the board to it,
`*1<their other node>` disconnects. Record the log while the person sends
the digits, then check:

```sh
devenv shell -- monitor --seconds 60 --log /tmp/asterism-link.log
grep -E "command|link leg|leg up|leg down|text leg" /tmp/asterism-link.log
```

Result: `command *3… : connecting …`, then `leg up … kind=Node … user="radio"`
and `text leg… "!NEWKEY1!"`. Before sending any audio over the link, check
the other node has nothing else linked (its `text … "L …"` line lists its
links; `L ` alone means none). Afterwards set that client's `may_command`
back to `"false"` (or remove the line), and keep `link_allowlist` unless the
person wants it gone.

## Release image instead of a build

Only for a `generic` board, with the files of the latest release at
https://github.com/pid1/asterism/releases/latest. This
replaces steps 2, 5, 8 and 9 and needs only Python 3.10 or newer, no Nix. From
the clone at the release's tag (`git checkout v<version>`):

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-provision.txt
shasum -a 256 -c SHA256SUMS --ignore-missing     # in the folder with the downloaded files
.venv/bin/esptool --chip esp32s3 write-flash 0x0 asterism-esp32s3-generic-<version>-merged.bin
.venv/bin/python firmware/tools/provision.py --check < /dev/null
.venv/bin/python firmware/tools/provision.py < /dev/null
.venv/bin/python firmware/tools/monitor.py --seconds 40 --log /tmp/asterism-boot.log
```

Results: the checksum line says `OK`; esptool prints `Hash of data verified.`; `provision.py` ends with `provision:
done.` (if it says `missing ... and no terminal to ask on`, the person runs
the same `provision.py` command in their own terminal); the boot log is
checked as in step 10, and its first line names `generic ESP32-S3`. The
merged image erases settings already on the board, so provision after every
fresh flash. Elsewhere in this guide, use `.venv/bin/python
firmware/tools/provision.py` for `devenv shell -- provision` and
`.venv/bin/python firmware/tools/monitor.py` for `devenv shell -- monitor`.

## Troubleshooting

| Symptom | Cause and fix |
|---|---|
| First `flash` fails with "Error while connecting to device" | The board's previous firmware presented a different USB serial port; after the reset into the bootloader the port name changed. `ls /dev/cu.usbmodem*` again, `export ESPFLASH_PORT=<new name>`, run `flash` again. Still failing: the person holds BOOT, presses and releases RST, releases BOOT; run `flash` again |
| The port name changed after a reset | Normal on first flash (above). Re-run `ls`, update `ESPFLASH_PORT` |
| `espflash monitor` shows "waiting for download" | Known macOS behaviour; use `monitor`. Unplug and replug the board if it stays in download mode |
| `config: not provisioned (no Wi-Fi settings in NVS)` | Nothing provisioned (new or erased board): run `provision` (step 9) |
| `Wi-Fi: not connected at start (… reason …)` | Wrong SSID/passphrase or 5 GHz-only network, or the access point is down. The node runs and keeps trying. The person fixes `secrets.toml`; run `provision` |
| `Wi-Fi bring-up failed`, restart after 30 s | The Wi-Fi driver did not start. If it repeats, power the board off and on |
| `registration: failed (HTTP status …)` or `(server refused the registration)` or `(reply has no ipaddr)` | Usually a wrong node password, or an `iax_port` that differs from the portal's server record. The person checks both in the portal and in `secrets.toml`, then `provision` |
| `registration: failed (transport: …)` | The board has no internet/DNS. Check the router. It retries by itself (5 s doubling to 5 min) |
| `provision: error: ESP-IDF's NVS partition generator was not found` | From source: run step 8 first. With a release image: run `provision.py` with `.venv/bin/python` after installing `requirements-provision.txt` |
| A generic board restarts in a loop (`Failed to init external RAM!`, or `Detected size(…) smaller than …`) | The board lacks 8 MB of octal PSRAM or 16 MB of flash; the generic build does not support it. Stop and tell the person |
| `provision: error: missing ... and no terminal to ask on` | Expected from an agent's shell. The person runs `provision` in their own terminal, or completes `secrets.toml` |
| `secrets check: FAILED` | A credential is in the image. Stop and report it; do not flash or share the image |
| `provision: error: the board has settings that writing your file would discard` | The board holds settings (made in the web UI or over Bluetooth) that the file lacks or changes; the lines above name them. Without a terminal `provision` refuses. Show the person the names: they run `provision` in their own terminal and answer, or, once they agree to discard them, run it again with `--yes` |
| `command *3… refused: node … not found` | No AllStarLink DNS record for that node, a failed DNS query, or (with `(not in link_allowlist)`) the allowlist blocked it |

## Erasing

`devenv shell -- espflash erase-flash` removes the firmware and every
setting, including the passphrase and node password. Afterwards `flash
<board>` brings the board back. On the MagTag espflash cannot do this: the
person puts it in download mode (hold Boot, press and release Reset,
release Boot), then `devenv shell -- esptool --chip esp32s2 erase-flash`.
