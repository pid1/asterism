# Security

What a node exposes and what it protects, as the code stands today. Short on
purpose. To report a vulnerability, see [SECURITY.md](../SECURITY.md).

## What the node exposes

- **One UDP port** for IAX2 (default 4569), to the internet through your
  port forward.
- **A second listener, on your local network only:** the
  [web UI](configuration.md#the-web-ui) on TCP port 80, on by default
  (`webui = "false"` turns it off). It refuses every request that does not
  come from a private or link-local address. There is no shell and no other
  remote management.
- **Outbound only:** HTTPS to the AllStarLink registration and app-auth
  services, and DNS. GitHub (HTTPS, `github.com` and
  `*.githubusercontent.com`) only when an update is asked for, or daily if
  you turn automatic updates on (off by default). See [Updates](updates.md).
- **Bluetooth LE, during an onboarding window only** (below; not on the
  MagTag, which has no Bluetooth). A second radio
  interface that can change every setting while it is open.

## Bluetooth onboarding

Settings can be written over Bluetooth LE
([profile](ble-onboarding.md)). That is a way in that does not need the
network or the USB cable, so it is kept narrow:

- **No calls during a window.** While a window is open the node refuses
  new calls and links, for up to 5 minutes (until set up, on a new board).
  Anyone who can press the button can do that; it is a local action.
- **Off unless a window is open.** Bluetooth is not initialised at all
  outside a window. A window opens when the board has no usable settings
  (until it is set up), after a 3-second button press on a configured board
  (5 minutes), after an apply (5 minutes, to read the result), and with
  `ble_boot_window` set, after every power-on (5 minutes). A configured
  board without a button and without `ble_boot_window` never listens.
- **Encrypted links only** (LE Secure Connections; legacy pairing is
  compiled out), one connection at a time, no bonds kept.
- **Passkey on boards with a display** (the E290 built with `display`, and
  the Nanit's clock): a fresh 6-digit passkey per pairing, shown on the
  board, typed into the client. Someone in radio range cannot pair or
  listen in without seeing the display. Five failed pairings close the window.
- **A button press on boards without one.** Their pairing (Just Works) does
  not authenticate the client, and **an attacker within Bluetooth range
  during the window can pair first, or sit in the middle of your
  connection and read the Wi-Fi passphrase and node password you send.**
  The board accepts settings only from a client admitted by a press on its
  button (one press, one client), which limits this to the moments you are
  at the board; it does not stop a nearby attacker. On a board with no
  button, the power-on that opened the window counts as that press. Use
  windows only where you trust everyone within range, and check the result.
- **Secrets are write-only.** No characteristic returns the Wi-Fi
  passphrase, node password or web admin password; they are never notified
  or logged, and the passkey is never logged (not even as a frame
  checksum). The web admin password is stored only as the web UI's salted
  hash ([the admin password record](configuration.md#the-admin-password-record)),
  never as text, and cannot be cleared back to the default over Bluetooth.
- **All or nothing.** Settings are staged in RAM and stored only after the
  whole configuration passes the same checks as `provision`; a dropped
  connection stores nothing.
- **Readable without pairing:** the profile version, firmware version,
  board name, pairing method, whether the board is set up and which
  settings it takes (the Info characteristic). The board's Bluetooth
  address is its fixed public one while it advertises.

## Who can connect

- **Fails closed.** A build with no authentication plugin accepts no inbound
  calls at all.
- **Call tokens** are required on every new call, so a spoofed source address
  cannot open one.
- **Other nodes** are looked up in AllStarLink DNS and must call from the
  address they are registered at (or pass the
  [same-NAT rule](configuration.md#same-nat)).
- **App users** are checked against AllStarLink's own app-auth service.
- **IAX clients** each have their own account: a username, a secret of at
  least 24 characters (`provision` generates random ones) and whether it
  may send link commands. There is no shared or default secret, and
  revoking one account leaves the others alone. See
  [Client accounts](configuration.md#client-accounts).
- **MD5 challenge-response** is the strongest method the protocol offers
  for clients. It is weak by modern standards: someone who captures a
  login can guess short secrets offline. Use long random secrets.
- **Inbound node lists** (`inbound_allow`, `inbound_deny`) limit which
  nodes may link in; deny wins over allow. See
  [Inbound node lists](configuration.md#inbound-node-lists).
- **Password guessing is rate limited**: 5 failed logins from one IPv4
  address or IPv6 /64 within a minute block it for a minute, and other
  sources cannot flush a block. Many sources (a botnet) still get 5 guesses
  a minute each. See [Failed logins](configuration.md#failed-logins).
- **A bad setting fails closed, item by item.** An unusable client account
  is disabled; an unusable inbound list refuses every node link in. The
  node keeps serving everything else and reports the problem. See
  [When a setting is unusable](configuration.md#when-a-setting-is-unusable).
- **Audio is not encrypted.** IAX2 voice crosses the internet in the clear,
  as it does on any AllStarLink node. Amateur radio rules expect that.

## The web UI

- **LAN only.** Requests from public addresses, carrier-grade NAT
  (100.64.0.0/10) and anything else that is not RFC 1918 private or
  link-local are refused before anything else is looked at, so an accidental
  port forward exposes nothing. Requests must also name the board by IP
  address or a local name (`.local`, `.lan`, `.home.arpa`, `.internal`, a
  single label), which stops a web page on the internet from reaching it
  through your browser by DNS rebinding.
- **Bounded request bodies.** A page request's body is read only up to
  8 KiB. A request with a larger body, or one no page handles, is answered
  and its connection closed without reading the body, so a large upload to
  the wrong place cannot keep the web server busy.
- **Plain HTTP.** Traffic on your LAN, including the admin password when you
  log in, is not encrypted: anyone who can watch your Wi-Fi could read it.
  HTTPS is a possible later option.
- **The admin password** starts as `asterism` on every board. Until it is
  changed every page warns, and firmware update and any unsigned-image
  override are unavailable. It is stored as PBKDF2-HMAC-SHA256 with a random
  16-byte salt; the login limit, not the hash, is the defence against
  guessing. Five wrong passwords from one device pause its logins for 10
  minutes; twenty from all devices together pause every login.
- **The hash's cost.** 20 000 iterations. On the board the chip's SHA
  accelerator computes it (through ESP-IDF's mbedTLS, shared safely with
  TLS); in pure Rust it took about 2.1 s there, which is why it no longer
  does. The aim is about 250 ms per hash, so a login (one hash, none while
  the password is the default) and a password change (two: check the
  current password, hash the new one) each finish well under a second.
  When the web UI starts, the board checks its accelerated hash against a
  shared test vector and times it: if 20 000 iterations take more than
  300 ms, new passwords get the count that takes about 250 ms (never fewer
  than 5 000), stored in the record; existing records are always checked at
  their own count. The boot log says which. **Measured on an E290:** the
  accelerated hash took 1336 ms for 20 000 iterations, so new passwords
  there use 5 000 iterations (about 330 ms); a password change caused no
  watchdog reset. Fewer iterations make an offline guess at a stolen
  record cheaper; the record is only on the board's flash (readable with
  the board in hand, as NVS is not encrypted yet). Either way the hash runs in
  slices of 256 iterations with a 1 ms sleep between them, so it never
  holds core 0 for more than a few milliseconds and cannot starve other
  tasks or trip the watchdog. On the ESP32-S3 boards the node's audio runs
  on core 1; on the single-core MagTag it shares core 0 at a higher
  priority than the web UI. The default
  password is recognised by a constant-time comparison, never by hashing.
- **Sessions:** a random 128-bit token in an `HttpOnly`, `SameSite=Strict`
  cookie; at most four at once; each ends after 30 minutes idle or 12 hours.
  Every form carries a CSRF token, and a form posted from another site is
  refused. Changing the password ends every other session.
- **Link control needs a changed password.** A logged-in admin can link and
  unlink nodes from the status page and `POST /links.json`, under the node's
  own rules (`link_allowlist`, maintenance). Like firmware updates, this is
  refused while the admin password is the default, which is the same on every
  board. `nodectl` keeps the password it is given in
  `~/.config/asterism/nodes.json`, readable only by its user, as plain text;
  it sends it only to private addresses, and `nodectl logout` removes it.
- **Secrets are write-only.** No page, export or response contains the
  Wi-Fi passphrase, node password, client account secrets or admin password.
- **Anyone on your LAN** can read the status page (registration, the
  address AllStarLink sees, links, counters). If you do not trust your LAN,
  turn the web UI off.

## Updates

- **Signed.** A board installs an update only if its manifest is signed
  with the Ed25519 key the running firmware was built with, names this
  board, fits, and its image matches the manifest's SHA-256. A bad image is
  rolled back by itself after a failed self-test. Details:
  [Updates](updates.md).
- **Not Secure Boot.** The signature is checked by the application before
  it switches slots. No eFuses are burned, and anyone with the board and a
  USB cable can still flash any firmware on a board that is not
  [hardened](#hardening).
- **The development key is public.** A board you build yourself without
  setting `ASTERISM_OTA_PUBKEY_FILE` accepts updates signed with
  `firmware/keys/ota-dev-DO-NOT-USE.pem`, which anyone can use; it warns at
  boot. Build with your own key ([how](updates.md#your-own-key)). Release
  builds embed the release key, and the release workflow fails if an image
  holds the development key.
- **The release key** is a GitHub Actions secret in the `release-signing`
  environment, which needs the maintainer's approval for each run. Only the
  signing job can read it; that job runs OpenSSL and one short script, and
  the key is never printed.
- **The override** lets a logged-in admin (password changed) install an
  unsigned or differently signed image. It trusts the file instead of a
  key: use it only for your own builds. Unattended updates never use it.
- **Locked while the password is the default.** No update from the web UI,
  signed or not, while its admin password is the default.
- **No anti-rollback.** An admin can install an older signed release after
  confirming; nothing stops that, by design (no eFuses).
- **No new calls during an update.** An update starts only when no call or
  link is up, and the node refuses new calls and links (a REJECT saying
  maintenance is in progress) until it ends, 15 minutes at most. Someone
  who can start updates can therefore keep the node unreachable for that
  long, once per update; the web UI needs the admin password for that.

A board built with `--features no-auth` has no auth plugin at all: the
core's `DenyAll` is the only policy, and it refuses every inbound call and
link. That build exists to prove the node fails closed (AUTH-00), on any
board; it never adds a bypass.

## Hardening

**Off unless you turn it on, and irreversible when you do.** Published
images burn no eFuses, and a normal build cannot: `build-firmware` fails if
its configuration enables flash encryption, Secure Boot, anti-rollback, ROM
download-mode changes or NVS encryption. Hardening is a separate,
deliberate step with `harden` (`firmware/tools/harden.py`), which only
reports what it would do until you run `harden apply --execute` and type
the board's MAC to confirm.

```sh
harden --board B                         # the plan, both modes; touches nothing
harden keys                              # flash encryption key + NVS keys, in firmware/hardening.local/
ASTERISM_OTA_PUBKEY_FILE=~/asterism-ota.pub.pem harden build --mode release --board B
harden simulate --mode release --board B # the eFuse steps on a virtual eFuse file
harden apply --mode release --board B --port P [--secrets FILE]   # the exact commands (dry run)
harden apply --mode release --board B --port P [--secrets FILE] --execute   # after a typed confirmation
```

`--board` is `generic` (the default), `e290`, `nanit` or `magtag`; it picks
the chip (the MagTag is an ESP32-S2, the rest ESP32-S3s), the partition
table, where the bootloader goes and which eFuses the first boot burns (the
S2 has no USB JTAG, and burns `DIS_BOOT_REMAP` and `DIS_LEGACY_SPI_BOOT`
where the S3 burns `DIS_DIRECT_BOOT`). `--secrets` names the settings file
to write, as for `provision` (default `firmware/secrets.toml`).

What it does: burns a flash encryption key generated on your computer into
`BLOCK_KEY0` (read- and write-protected by the burn), then flashes a
hardened build (flash encryption, encrypted NVS, board id
`<board>-hardened`), the NVS keys and your settings encrypted with them.
On that build's first boot the bootloader encrypts the flash with the key
and burns the rest (`harden plan` lists every eFuse, per mode). Updates to a
hardened board must be hardened builds signed with your own key: it refuses
release images (another board id) and the public development key.

**What is protected, by mode:**

| | Not hardened (default) | Hardened, development mode | Hardened, release mode |
|---|---|---|---|
| Settings (Wi-Fi passphrase, node password, client account secrets) read from a powered-off board's flash chip | Readable in plain text | Encrypted (NVS keys in the `nvs_keys` partition, flash-encrypted) | Encrypted |
| Settings read with USB and esptool | Readable (`read-flash`) | **Readable**: anyone can flash their own firmware, have the chip encrypt it, and read the settings with it | Not readable: flash cannot be read in Secure Download Mode, and only images encrypted with your key run |
| Firmware replaced over USB | Yes, anything | Yes, anything (the chip encrypts it) | Only images encrypted with your key (`espsecure encrypt_flash_data` with `flash-encryption-key.bin`); anything else does not boot |
| Firmware replaced over the network | Signed updates only ([Updates](updates.md)); the override for a logged-in admin | Same, hardened builds signed with your key | Same |
| JTAG | On | Off for good | Off for good |
| `provision` over USB | Works | Works (encrypts with `hardening.local/nvs-keys.bin`) | Works (plaintext writes are allowed in Secure Download Mode; encrypts the same way) |
| Undo | Nothing to undo | **No** (encryption can be switched off once, by burning more) | **No** |

Not protected in any mode: someone holding the board **and** your
`hardening.local/` key files (keep them offline); audio and IAX2 (not
encrypted, as on every AllStarLink node); attacks on a running board
(fault injection, side channels); and firmware authenticity at boot: there
is no Secure Boot, so flash encryption keeps code from being *replaced*
usefully (in release mode) but does not cryptographically verify it.
Secure Boot v2 is not part of hardening yet.

**Verified on one Nanit (ESP32-S3), development mode, 2026-12-12:**
`harden apply --execute` burned the key and flashed; the first boot
encrypted the flash and burned the development-mode eFuses
(`get-security-info`: flash encryption on, `SPI_BOOT_CRYPT_CNT` 0x1,
`BLOCK_KEY0` an XTS-AES-128 key). The node then booted with its encrypted
settings (`NVS partition "nvs" is encrypted`), joined Wi-Fi and registered,
as board `nanit-hardened` taking only the owner's key. Read back over USB,
the settings partition held none of the Wi-Fi name, Wi-Fi passphrase or
node password, and the app was ciphertext. `provision` found flash
encryption on, wrote encrypted settings, and the board used them. A
hardened build signed with the owner's key installed with `ota_url` into
the other (encrypted) slot and passed its self-test; a normal Nanit package
was refused (`built for board nanit, this board is nanit-hardened`).

**Not yet verified on hardware:** release mode (Secure Download Mode, flash
that cannot be read back), any ESP32-S2 board (the MagTag's hardened build
compiles and its bootloader fits in the S2's 0x7000 bytes from 0x1000, so
it logs nothing: `sdkconfig.hardened.esp32s2`; its eFuse steps pass on
virtual eFuses), and the E290 and generic builds on hardware. Try release
mode first on a board you are prepared to lose.

## What is not protected yet

- **Stored settings are not encrypted** unless you [harden](#hardening) the
  board. Anyone holding an unhardened board can read its Wi-Fi passphrase
  and node password out of flash. Erase a board before you give it away.
- **No security review.** Nobody independent has audited this code.

Passwords are never printed by the firmware or the tools, and release images
contain no credentials.
