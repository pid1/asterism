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
  you turn automatic updates on (off by default); an `ota_url` you provision is
  fetched once from wherever it points. See [Updates](updates.md).
- **Outbound only if you turn them on:** status reports to the AllStarLink
  stats service, over plain HTTP as ASL3 sends them (`statpost`); requests to
  your router to open the node's port (`port_mapping`); and the text of mesh
  messages to ElevenLabs over HTTPS ([Mesh messages](mesh.md)).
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
  the board in hand, unless it is hardened). Either way the hash runs in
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
- **Not Secure Boot, unless you add it.** The signature is checked by the
  application before it switches slots. No eFuses are burned, and anyone
  with the board and a USB cable can still flash any firmware on a board
  that is not [hardened](#hardening). A board hardened with
  [Secure Boot](#secure-boot-v2) also checks a second signature, by your
  Secure Boot key, on every image it installs and boots.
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
harden --board B [--secure-boot]         # the plan, both modes; touches nothing
harden keys                              # flash encryption key, NVS keys, Secure Boot signing key,
                                         # in firmware/hardening.local/
ASTERISM_OTA_PUBKEY_FILE=~/asterism-ota.pub.pem harden build --mode release --board B [--secure-boot]
harden simulate --mode release --board B [--secure-boot] # the eFuse steps on a virtual eFuse file
harden apply --mode release --board B [--secure-boot] --port P [--secrets FILE]   # the exact commands (dry run)
harden apply --mode release --board B [--secure-boot] --port P [--secrets FILE] --execute   # after a typed confirmation
harden simulate --upgrade --mode release --secure-boot --board B   # the upgrade's eFuse steps, virtually
harden upgrade --mode release --secure-boot --board B --port P [--secrets FILE] [--execute]   # development mode -> release + Secure Boot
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
| Firmware replaced over USB | Yes, anything | Yes, anything (the chip encrypts it) | In principle only images encrypted with your key (`espsecure encrypt_flash_data` with `flash-encryption-key.bin`). On an ESP32-S3 with Secure Boot, the ROM refused writes to either app slot in Secure Download Mode (below), so update such a board over the network |
| Firmware replaced over the network | Signed updates only ([Updates](updates.md)); the override for a logged-in admin | Same, hardened builds signed with your key | Same |
| JTAG | On | Off for good | Off for good |
| `provision` over USB | Works | Works (encrypts with `hardening.local/nvs-keys.bin`) | Works (encrypts the same way, and writes with esptool: espflash cannot connect in Secure Download Mode, and esptool writes the NVS-encrypted image with `--force`, which it wants for any plaintext write there) |
| Undo | Nothing to undo | **No** (encryption can be switched off once, by burning more) | **No** |

Not protected in any mode: someone holding the board **and** your
`hardening.local/` key files (keep them offline); audio and IAX2 (not
encrypted, as on every AllStarLink node); attacks on a running board
(fault injection, side channels); and, without `--secure-boot`, firmware
authenticity at boot: flash encryption keeps code from being *replaced*
usefully (in release mode) but does not cryptographically verify it.
[Secure Boot v2](#secure-boot-v2) adds that check.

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

**Verified on the same Nanit, upgraded to release mode with Secure Boot,
2026-12-19:** see [Secure Boot v2](#secure-boot-v2).

**Not yet verified on hardware:** `harden apply` in release mode (the
upgrade reached release mode another way), any ESP32-S2 board (the MagTag's hardened build
compiles and its bootloader fits in the S2's 0x7000 bytes from 0x1000, so
it logs nothing: `sdkconfig.hardened.esp32s2`; its eFuse steps pass on
virtual eFuses), and the E290 and generic builds on hardware. Try release
mode first on a board you are prepared to lose.

### Secure Boot v2

**Opt-in on top of hardening, and permanent.** Run on one board so far, by
`harden upgrade` (below).
`--secure-boot` adds Secure Boot v2 to `plan`, `build`, `simulate` and
`apply`. On its first boot such a board burns `SECURE_BOOT_EN`; from then
on the chip's ROM runs only a bootloader signed with your Secure Boot key,
and the bootloader only apps signed with it, for as long as the chip
exists. There is no development mode for Secure Boot and no way to turn it
off or change the key. **If you lose `secure-boot-signing-key.pem`, the
board can never run new firmware again.**

Why RSA-3072: it is the only Secure Boot v2 scheme the ESP32-S3 and ESP32-S2
ROMs verify (ESP-IDF v5.5.5's `soc_caps.h` has `SOC_SECURE_BOOT_V2_RSA` and
no `SOC_SECURE_BOOT_V2_ECC` for either chip; ECDSA Secure Boot v2 is for
newer chips). Signatures are RSASSA-PSS with SHA-256, made with
`espsecure sign_data --version 2`.

What it adds:

- `harden keys` also generates `secure-boot-signing-key.pem` (RSA-3072,
  mode 600, in a private directory) with `secure-boot-public-key.pem` and
  `secure-boot-key-digest.bin` (the SHA-256 that goes into eFuse) beside it.
  Existing keys are never overwritten.
- `harden build --secure-boot` adds `firmware/sdkconfig.hardened-secureboot`
  to the hardened overlays (never `sdkconfig.defaults`: normal and
  published builds burn no eFuses, and `build-firmware` still fails if
  their configuration names Secure Boot). It builds into
  `firmware/target/hardened-<mode>-secureboot/`, makes the app image the way
  ESP-IDF's own Secure Boot build does (`esptool elf2image
  --secure-pad-v2`, so the signed part ends on a 64 KiB boundary), signs the
  bootloader and app with your key on this computer (no key path is ever
  written into a build's configuration), and checks both with
  `espsecure verify_signature` and your public key's digest. It refuses a
  build whose configuration has any of ESP-IDF's options that weaken Secure
  Boot (JTAG allowed, unused key slots left open, eFuse read protection
  left changeable, and so on). The board id of such a build ends in
  `-hardened-sb`.
- `harden apply --secure-boot` checks, before it touches the board, that the
  bootloader and app it will flash verify with your Secure Boot public key
  (a bootloader signed with any other key would never boot again), and that
  Secure Boot is off and `BLOCK_KEY1` is free. After the typed confirmation
  it burns the flash encryption key as before, then the digest of your
  Secure Boot **public** key into `BLOCK_KEY1` as `SECURE_BOOT_DIGEST0`
  (`espefuse burn_key_digest`; the private key never leaves the computer
  and never reaches espefuse), and flashes the signed images with their
  headers as built (`--flash_size keep`: the signature covers them).
- On the first boot the bootloader checks its own and the app's signatures
  against that digest, then burns the Secure Boot eFuses, then the flash
  encryption ones. `harden plan --secure-boot` lists every one, in order,
  with what it makes permanent:

  | Stage | ESP32-S3 | ESP32-S2 (MagTag) |
  |---|---|---|
  | `apply --execute` | `BLOCK_KEY0` flash encryption key; `BLOCK_KEY1` Secure Boot key digest (write-protected, readable), `KEY_PURPOSE_1` = `SECURE_BOOT_DIGEST0` | the same |
  | First boot, Secure Boot | `SECURE_BOOT_KEY_REVOKE1`, `SECURE_BOOT_KEY_REVOKE2` (no other key can ever be added), `DIS_DIRECT_BOOT`, release mode: `ENABLE_SECURITY_DOWNLOAD`, then `DIS_USB_JTAG`, `DIS_PAD_JTAG`, `SOFT_DIS_JTAG` = 7, `SECURE_BOOT_EN` | `SECURE_BOOT_KEY_REVOKE1`, `SECURE_BOOT_KEY_REVOKE2`, `DIS_BOOT_REMAP`, `DIS_LEGACY_SPI_BOOT`, release mode: `ENABLE_SECURITY_DOWNLOAD`, then `HARD_DIS_JTAG`, `SOFT_DIS_JTAG`, `SECURE_BOOT_EN` |
  | First boot, flash encryption | as without Secure Boot, less what is already burned | the same |
  | Write protection | `RD_DIS` (no key block can be made unreadable later), and in release mode `SPI_BOOT_CRYPT_CNT` and `DIS_ICACHE` as before | the same |

  The lists come from ESP-IDF v5.5.5's `secure_boot_v2/secure_boot.c` and
  `esp32s3/` and `esp32s2/secure_boot_secure_features.c` with the
  configuration in `sdkconfig.hardened-secureboot`.
- `harden simulate --secure-boot` runs that whole sequence against a virtual
  eFuse file, with a throwaway Secure Boot key that signs a stand-in image,
  and checks the summary it ends with: every value the plan lists,
  `BLOCK_KEY1` readable, write-protected and holding the digest that the
  stand-in's signature block carries, the key purposes write-protected,
  slot 0 not revoked, the flash encryption key unreadable. It passes for
  both chips in both modes.

**Updates** to a Secure Boot board carry two signatures: the app image is
signed with your Secure Boot key (`harden build` does it), and the update
package's manifest is signed with your Ed25519 update key over the signed
image's SHA-256. ESP-IDF on the board refuses an image without a valid
Secure Boot signature before it can boot it, after the Ed25519 checks;
`asterism-ota-tool sign` and `verify` make the same check on your
computer (see [Updates](updates.md#secure-boot-boards)). The bootloader is
never updated over the network.

**What it changes, by mode.** In release mode, only images signed with your
Secure Boot key and encrypted with your flash encryption key run, and flash
cannot be read over USB. In development mode the chip still encrypts
whatever is flashed over USB, but an image not signed with your Secure Boot
key does not boot, so someone holding the board can no longer simply run
their own firmware to read the settings. ROM download mode stays fully
open in development mode, and flash encryption can still be switched off
once by burning more; it is still for a spare board.

**Room for the bootloader.** A Secure Boot bootloader is padded to 4 KB and
followed by a 4 KB signature sector, and has to end below the partition
table at 0x8000, so the flash layout and `provision`'s offsets stay those of
a normal build. With Secure Boot and flash encryption, the ESP32-S3's
bootloader came to 0x9000 bytes at the warning log level, which does not
fit; `sdkconfig.hardened-secureboot` therefore turns the bootloader's log
off (as the MagTag's hardened build already does). The ESP32-S3 bootloader
is then 24 800 bytes in release mode (24 688 in development mode), 28 672
padded and 32 768 signed: it fits exactly, with about 3.8 KB to spare inside
its last sector. **The cost:** a Secure Boot
bootloader prints nothing, not even a failed signature check on the first
boot.

**Upgrading a board hardened in development mode.** `harden apply` stops
on a board whose flash is already encrypted. `harden upgrade --mode release
--secure-boot` takes such a board (ESP32-S3 only) to release mode with
Secure Boot, keeping its flash encryption key:

1. Read-only checks: flash encryption on with `SPI_BOOT_CRYPT_CNT` at
   exactly 1 (development mode), an XTS-AES-128 key in `BLOCK_KEY0`, download
   mode still able to encrypt, Secure Boot and Secure Download Mode off,
   `BLOCK_KEY1` free (or already holding your digest). Then the board's
   bootloader is read raw and decrypted with `flash-encryption-key.bin`: it
   must give an image for this chip, or the file is not the board's key and
   nothing happens (in release mode, that file is the only way to recover
   the board over USB).
2. After you type `UPGRADE <MAC>`: the encrypted settings, otadata blanked
   (written as 0xFF: esptool will not erase flash on a board with security
   features on), and the signed bootloader, partition table, app and NVS keys written
   **encrypted by the chip** (`write_flash --encrypt-files`, which download
   mode can still do in development mode).
3. The burns: your Secure Boot key's digest into `BLOCK_KEY1`, then release
   mode's flash encryption eFuses, `SPI_BOOT_CRYPT_CNT` to 7 and
   `DIS_DOWNLOAD_MANUAL_ENCRYPT`. The bootloader would not burn these: its
   flash encryption stage never runs on a board that is already encrypted
   (ESP-IDF v5.5.5's `esp_flash_encrypt_check_and_update`).
4. The restart. The first boot runs only the Secure Boot stage:
   `SECURE_BOOT_KEY_REVOKE1` and `2`, `ENABLE_SECURITY_DOWNLOAD`,
   `SOFT_DIS_JTAG`, `SECURE_BOOT_EN`, and write protection of `RD_DIS`
   (done at once because flash encryption is already on). What development
   mode burned (JTAG, `DIS_DIRECT_BOOT`, the download-mode caches) stays.

Two write protections of a fresh release-mode board are left out, on
purpose: `SPI_BOOT_CRYPT_CNT`'s (on the ESP32-S3 the same bit protects
`SECURE_BOOT_EN`, which the first boot still has to burn; a counter at its
maximum cannot change, and ESP-IDF counts that as release mode) and
`DIS_ICACHE`'s (its bit covers eFuses the Secure Boot stage burns, and once
Secure Download Mode is on nothing can burn it later). `harden simulate
--upgrade` runs every step from a blank virtual chip through development
mode to the upgraded board and checks the result, the counter going from
0x1 to 0x7 included.

**Debugging a Secure Boot board's boot** (the owner's decision of
2026-12-18: the log stays off in these builds). The bootloader's log cannot
simply be turned back on at this flash layout: even at the error level
(`CONFIG_BOOTLOADER_LOG_LEVEL_ERROR`) the ESP32-S3's bootloader is 0x9000
bytes and the build stops with "Bootloader binary size 0x9000 bytes is too
large" (measured 2026-12-18). What still works:

- **The app's log.** Once the bootloader hands over, the app logs as usual
  on the USB console (`monitor`), including its reset reason.
- **The eFuses.** `espefuse --port P summary` and `esptool --port P
  get-security-info` (read-only) show what the first boot burned: Secure
  Boot, its key digest, and flash encryption.
- **The same firmware without Secure Boot.** On an ESP32-S3, `harden
  build` without `--secure-boot` (flash encryption only) builds the same
  app with a bootloader that logs at the warning level
  (`sdkconfig.hardened`); reproduce a boot problem there first, on a spare
  board. (The MagTag's hardened bootloader logs nothing either, for room.)
- **A debug layout (not tried).** Raising `CONFIG_PARTITION_TABLE_OFFSET`
  (for example to 0xA000) would give the bootloader room to log, but every
  offset `provision`, `flash` and `harden` use would move with it. It would
  be for working out a boot problem on a board you then erase, never one
  you keep.

**The MagTag (ESP32-S2) does not fit.** Its bootloader starts at 0x1000,
so a signed one has 0x7000 bytes: at most 0x6000 (24 576) before signing.
With Secure Boot and flash encryption and no log at all it is 26 144 bytes
(ESP-IDF's S2 Secure Boot code is larger than the S3's; the MagTag's own
startup recorder adds only a few hundred bytes), so `harden build
--secure-boot --board magtag` stops with "does not fit this board with
Secure Boot; nothing was signed". Making room would mean moving the
partition table, which changes the flash layout every MagTag tool relies
on, and existing MagTags could only move to it by a full USB reflash. The
owner's decision of 2026-12-18: **the MagTag does not get Secure Boot**; it
keeps flash encryption with encrypted settings and signed updates. The MagTag's Secure Boot eFuse steps do pass
`harden simulate`, so the plan for it is checked as far as it goes. Flash
encryption alone (without `--secure-boot`) is unchanged on the MagTag.

**Verified on one Nanit (ESP32-S3), 2026-12-19:** the board hardened in
development mode on 2026-12-12 was upgraded with `harden upgrade --mode
release --secure-boot --execute`. The key check passed (its bootloader,
read raw and decrypted with `flash-encryption-key.bin`, was an ESP32-S3
image); the encrypted writes, the digest burn and `SPI_BOOT_CRYPT_CNT 7
DIS_DOWNLOAD_MANUAL_ENCRYPT 1` succeeded. On its first boot ESP-IDF's
bootloader accepted the pre-burned digest and the signed app booted:
`esptool get_security_info` (in Secure Download Mode) then showed Secure
Boot enabled, `BLOCK_KEY1` as `SECURE_BOOT_DIGEST0`, digest slots 1 and 2
revoked, `SPI_BOOT_CRYPT_CNT` 0x7, JTAG permanently off; espflash found the
chip in Secure Download Mode and register reads refused. The node booted as
board `nanit-hardened-sb` with its encrypted settings, joined Wi-Fi,
registered and served its web UI, and restarted cleanly. `provision` then
wrote new encrypted settings (esptool, in Secure Download Mode) and the
board used them, and it passed BR-03 with 7 talkers for 10 minutes (see
the [Nanit page](platforms/nanit-light-and-sound.md)).

**On hardware (2026-12-19, the Nanit upgraded above):**

- **An update over the network works.** A signed update from `ota_url`
  installed, passed the Secure Boot check and kept running
  ([Updates](updates.md#secure-boot-boards)).
- **USB recovery of the app does not.** In Secure Download Mode the ROM
  accepted writes to `otadata` and the settings (`provision` works), but
  refused every write to `ota_0` or `ota_1`, pre-encrypted or not, with
  esptool 4.14 and 5.x (`Failed to enter flash download mode (result was
  0106)`). So a release-mode Secure Boot board whose app slots both fail
  can not be recovered over USB. Keep one known-good image in a slot, and
  install new firmware only by update. Blanking `otadata` over USB still
  works, and makes the board start from `ota_0`.

**Not yet verified on hardware:** `harden apply --secure-boot --execute` on
a fresh board (the eFuses its first boot burns in one go) and the
bootloader's own output (it logs nothing). What has run: `harden build --secure-boot` for the generic
build in both modes and for the Nanit, where it runs (above); the E290 shares
the bootloader configuration but was not built with Secure Boot; the virtual-eFuse
simulation for both chips in both
modes, and the host checks of signed images (tests with images signed by
`espsecure`). Try it first on a board you are prepared to lose.

## What is not protected yet

- **Stored settings are not encrypted** unless you [harden](#hardening) the
  board. Anyone holding an unhardened board can read its Wi-Fi passphrase
  and node password out of flash. Erase a board before you give it away.
- **No security review.** Nobody independent has audited this code.

Passwords are never printed by the firmware or the tools, and release images
contain no credentials.
