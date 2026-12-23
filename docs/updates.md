# Updates

A board can replace its own firmware over the network: it writes the new
image into its second app slot, checks it, boots it, and goes back to the
old one by itself if the new one does not pass a self-test. Updates are
signed, and only happen when you ask (or when you turn on automatic
updates, which are off by default).

**Status.** Every check below has a host test, and the web UI's firmware
page and upload route also run against a stand-in on `asterism-host`.
Updates start from the web UI's **Firmware** page
([web UI](configuration.md#the-web-ui)) or with the one-shot `ota_url`
setting below.

**Verified on hardware** (a Heltec E290, December 2026):

- a signed update uploaded to the board (1.8 MB in about 37 s), the restart
  into it and its self-test;
- rollback after an image that crashes, back to the previous version,
  including when an installed update was replaced by a second install
  before the restart;
- a second install refused while one waits for a restart;
- the check before an upload (`/firmware/check`, 30 to 80 ms) agreed with
  the upload itself in every case tried: default password, not logged in,
  another key, a bad signature, another board, an older version with and
  without the confirmation, a pending update with and without replacing
  it, a call up, an unsigned image with the override, and a version that
  does not match the manifest. A bad image hash passes the check and fails
  at the end of the upload with a readable reply;
- the one-shot `ota_url` setting: fetched once, installed, restarted and
  passed its self-test;
- installing an update signed with the release key: a generic build running the
  0.1.0 release (on an E290) fetched the 0.1.1 release's package with `ota_url`
  from a computer on the same network, installed it, passed its self-test and
  kept its settings;
- an unauthenticated large POST during an upload: refused at once, the
  upload installed, pages still answered, no reset;
- an aborted upload: the next one accepted a few seconds later;
- a stalled upload is dropped by the receive timeout after about 12 s (the
  15-minute limit below is only a backstop).

**Not verified on hardware yet:**

- the daily automatic-update schedule;
- that `ota_url` never replaces a pending update (host tests only);
- the Firmware page in a real browser: its requests were driven by a
  script, which is how the check before an upload and the upload were
  tested;
- fetching a release from GitHub ("Fetch and install" and automatic
  updates).

## The two app slots

The flash has two 3 MB app slots, `ota_0` and `ota_1`
([flash layout](development.md#flash-layout)); on the MagTag's 4 MB flash
each is 1984 KiB (`firmware/partitions-4mb.csv`). The board runs from one and
an update is written into the other. Nothing about the running slot changes
until the new image has been completely received and checked.

## Starting an update

| How | Who can | Signed with this board's key? | Older version? |
|---|---|---|---|
| Upload a file on the web UI's Firmware page | A logged-in admin whose password is not the default | Required, unless the admin uses the override | Only after the UI warns and the admin confirms |
| "Fetch and install" on the Firmware page | Same | Same | Same |
| Automatic updates (daily), off by default | The board, after an admin turned it on | Required, no override | Never: only newer releases |
| `ota_url` written with `provision` over USB | Whoever holds the board and its USB cable | Required, no override | Only with `ota_allow_older = "true"` |

While the web UI's admin password is still the default, every update from
the web UI, signed or not, and the override are refused. Change the
password first.

### `ota_url` over USB

Put the update package (`asterism-<board>-ota.bin`) where the board can
fetch it, for example on a computer on the same network:

```sh
python3 -m http.server 8000      # in the directory holding the package
```

then add to `firmware/secrets.toml` and provision:

```toml
ota_url = "http://192.0.2.10:8000/asterism-esp32s3-generic-ota.bin"
```

```sh
provision
```

The board restarts, starts the node, and then fetches the URL once. It
clears `ota_url` from its settings before it starts, so a bad URL can not
make it loop; remove the line from `secrets.toml` too. Plain HTTP is
acceptable here because the package's signature, not the transport, is what
the board trusts; redirects are followed only to `https://`. The log says
what happened (`update: installed 0.2.0 (signed with this board's key,
...)`) and the board restarts into the new image when no call is up.

## What the board checks

Before it writes a single byte of the image, from the package's first 184
bytes (the manifest):

1. it is an Asterism update manifest and is well formed;
2. it names this board (`esp32s3-generic`, `e290`, `nanit` or `magtag`;
   [hardened](security.md#hardening) builds add `-hardened`, and those with
   [Secure Boot](security.md#secure-boot-v2) `-hardened-sb`; boards of two
   kinds never take each other's images);
3. the image fits the slot;
4. the manifest is signed with the key the **running** firmware was built
   with (unless an admin used the override);
5. the version is newer than the running one; the same version is allowed
   as a reinstall from the web UI or USB; an older one needs the downgrade
   confirmation; unattended updates take only newer ones.

Then, as the image streams in: its header must be an app for the board's
own chip (ESP32-S3, or ESP32-S2 on the MagTag); the
version in its app descriptor (Asterism builds put the crate version there)
must be the manifest's, so the version checked against the running one is
the version that will run ("the package is signed as version 0.1.1, but the
image inside it is version 0.1.0"; `asterism-ota-tool sign` refuses to make
such a package); it must not run past the size in the manifest; and at the
end its SHA-256 must equal
the manifest's. ESP-IDF then checks the image itself (segments, checksum,
its own appended hash, and on a Secure Boot board its Secure Boot
signature: [below](#secure-boot-boards)). Only after all of that is the new slot marked as
the one to boot. Any failure leaves the running firmware as it was.

The board never holds the image in RAM: it hashes and writes it in 4 KB
pieces.

## Calls are never disturbed

Erasing a flash sector stalls the node's 20 ms audio tick for tens of
milliseconds (on the ESP32-S3 boards it stalls the other core, where the
tick runs; the MagTag has a single core): on an E290 a 1.8 MB upload made
about 450 ticks run more than 5 ms late, the worst by 49 ms. So:

- an update does not start while any call, link or call setup is up: an
  upload or "fetch latest" is refused with "a call is up; try again when
  it ends", and an automatic update or `ota_url` waits for an idle node;
- **while an update runs, the node refuses new calls and links**: a caller
  gets a REJECT ("Maintenance in progress, try again later", Q.850 cause
  41) and `*3`/`*2` link commands fail. So writing never waits for a call.
  This replaces the earlier behaviour, where writing paused during a call
  (up to 10 minutes);
- an update that has not finished 15 minutes after it started is
  abandoned, which lets calls in again;
- the restart into a new image waits until no call is up.

The update takes the board's maintenance lock, which the node thread
confirms before the update checks that nothing is up, so no call can slip
in between. The same lock makes an update, a Bluetooth onboarding window
(boards with Bluetooth) and a web UI settings save mutually exclusive: one of them while another
runs is refused with a message naming the other. The 60 s status line says
`maintenance: a firmware update in progress; new calls and links refused`
while it holds.

## Rollback

A new image boots once as "pending verify". Within 5 minutes of boot it
must pass a self-test:

- the network is up (the board has an address);
- registration with AllStarLink succeeded, if a node password is set;
- the node's 20 ms tick is running (250 ticks seen).

If it passes, the board marks the image valid and logs `update: updated to
0.2.0: self-test passed`. If it fails, the board logs what was missing,
marks the image invalid and restarts into the previous one. If the new image
crashes, hangs (the task watchdog restarts it) or never gets as far as the
self-test, the bootloader reverts it on the next restart, and a timer
reverts it after 6 minutes regardless. After a rollback the board logs and
remembers `rolled back: ...`, which the web UI shows. It says "rolled back"
only for an update that actually started; an installed update whose slot no
longer holds a valid image when the board restarts (it was replaced, or the
write that replaced it was interrupted) is reported as `the installed update
... never ran`.

A new image that has not passed its self-test yet refuses further updates,
so the only known-good image in the other slot is never overwritten.

An update that is installed and waiting for a restart is not overwritten by
accident either: another upload or fetch is refused ("an update is already
installed and waiting for a restart") unless the admin confirms replacing it.
Then, before the new image's first byte is written, the board erases the
boot entry that pointed at the pending update, so the half-written slot can
never boot in its place; a manifest that is refused changes nothing.
Automatic updates and `ota_url` never replace a pending update.

### How the bootloader chooses, step by step

The `otadata` partition holds two entries, one per flash sector. Each
carries a sequence number, which names a slot (`(seq - 1) % 2`: odd for
`ota_0`, even for `ota_1`), and a state. ESP-IDF v5.5.6 with
`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` (in the bootloader `build-firmware`
makes and `flash` writes) does this:

1. Installing an update (`esp_ota_set_boot_partition`) writes a new entry,
   state NEW, into the sector that does **not** hold the currently active
   entry. The active entry is the valid one (sequence set, CRC right, state
   neither INVALID nor ABORTED) with the higher sequence number.
2. At every boot the bootloader first turns any PENDING_VERIFY entry into
   ABORTED (an image that started and was not confirmed before this
   restart), then boots the active entry's slot, turning NEW into
   PENDING_VERIFY. If that image does not load it tries the other slot,
   without changing `otadata`.
3. The app confirms itself after its self-test
   (`esp_ota_mark_app_valid_cancel_rollback`: the active entry becomes
   VALID) or marks itself INVALID and restarts.
4. If **no** entry is valid (for example both ABORTED) and there is no
   factory partition (there is none in Asterism's partition table), the
   bootloader boots `ota_0` whatever state its entry is in, and moves on to
   `ota_1` only if `ota_0`'s image does not load.

So rollback works only while an entry for the confirmed slot survives. Rule
1 is where it can be lost: if the active entry names the slot being
installed rather than the running one, the new entry overwrites the running
slot's. That happened on a test board after several installs into `ota_0`
in a row with no restart: the second one wrote sequence 3 (`ota_0`) over the
entry that named `ota_1`. When the crashing image was then aborted (both
entries ABORTED, sequence 3), rule 4 booted it again on every restart.

The board now keeps that entry, and checks it:

- Before it selects a new image, an active entry that names the slot being
  written is erased, and if no valid entry then names the running slot one
  is written for it (and marked valid); the new entry then goes into the
  other sector. After selecting it, the board checks that a valid entry
  still names the running slot, and otherwise switches back and refuses the
  install. (`slots::prepare_activation` and `slots::fallback_intact`; a
  model of the rules above in `crates/asterism-plugin-ota/tests/otadata.rs`
  replays the failure, and checks thousands of random histories of
  installs, interrupted writes, crashes and restarts.)
- A second install while one waits for a restart needs the admin's
  confirmation, and the pending entry is erased before the first byte of
  the replacement is written.
- First thing at boot, an image whose own entry is ABORTED or INVALID (rule
  4 booted it because nothing else was left) checks the other slot; if that
  holds a valid image, it selects it and restarts. This needs no `otadata`
  entry for the other slot: it writes one. It cannot help an image that
  crashes before `main` starts.

`flash` (USB) erases `otadata` and writes the app to `ota_0`, so a USB flash
always boots what was flashed, whatever earlier updates left behind.

Rollback needs the bootloader built with
`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, which boards get from a USB flash
of this version or later (an update replaces the app, never the
bootloader). A board flashed before then warns at boot after its first
update: `the bootloader has no rollback support`. Flash it once over USB
with the merged image.

No anti-rollback eFuses are burned: an admin can always go back to an older
version, after confirming.

## Signing

Each update package is the signed manifest followed by the app image. The
manifest carries the board id, version, image size, the image's SHA-256 and
the signer's key id, and is signed with Ed25519. The board's firmware has
one public key compiled in, and accepts only packages signed with it.

This is a check the firmware makes before it switches slots. It is **not**
Secure Boot: it burns no eFuses, and someone with the board and a USB
cable can still flash anything (see [Security](security.md)), unless the
board was hardened with Secure Boot ([below](#secure-boot-boards)).

| Build | Key compiled in | Who can sign updates it accepts |
|---|---|---|
| Release images | The project's release key (`firmware/keys/ota-release.pub.pem`) | The maintainer, through the release workflow |
| Your own build, default | The development key (`firmware/keys/ota-dev-DO-NOT-USE.pub.pem`) | **Anyone**: its private half is in the repository. The board warns at boot |
| Your own build with your key | Yours | You |

### Your own key

```sh
cargo run -p asterism-ota-tool -- keygen --private ~/asterism-ota.pem --public ~/asterism-ota.pub.pem
ASTERISM_OTA_PUBKEY_FILE=~/asterism-ota.pub.pem build-firmware generic
cargo run -p asterism-ota-tool -- sign --key ~/asterism-ota.pem --board esp32s3-generic \
    --version 0.2.0 --image firmware/target/xtensa-esp32s3-espidf/release/asterism-esp32s3-generic.bin \
    --manifest out.manifest --package asterism-esp32s3-generic-ota.bin
```

Flash that build over USB once; from then on the board accepts updates you
sign. (`openssl genpkey -algorithm ed25519` makes a key the tool accepts
too.) Keep the private key off the board and out of any repository. A board
built with your key refuses the project's releases unless an admin uses the
override, and the other way round.

Check a package against a key on your computer, with exactly the checks a
board runs:

```sh
cargo run -p asterism-ota-tool -- verify --public ~/asterism-ota.pub.pem \
    --board esp32s3-generic --running 0.1.0 --package asterism-esp32s3-generic-ota.bin
```

`sign` and `body` take the chip from the image's header, and with it the
slot the image must fit: 3 MB on the ESP32-S3 boards, 1984 KiB (2031616
bytes) on the MagTag. `verify` checks for an ESP32-S3 image unless given
`--chip esp32s2`, so check a MagTag package with:

```sh
cargo run -p asterism-ota-tool -- verify --public ~/asterism-ota.pub.pem \
    --board magtag --chip esp32s2 --running 0.1.0 --package asterism-magtag-ota.bin
```

`--slot-size N` overrides the slot size on all three, for a board with
another partition table.

### Secure Boot boards

A board hardened with `harden ... --secure-boot` (board id
`<board>-hardened-sb`; [Security](security.md#secure-boot-v2)) runs only
images signed with its owner's Secure Boot key, so its updates are signed
twice:

1. `harden build --secure-boot` signs the app image with your Secure Boot
   key (RSA-3072, `espsecure sign_data --version 2`): the result is
   `firmware/target/hardened-<mode>-secureboot/xtensa-<chip>-espidf/release/<crate>-signed.bin`.
2. `asterism-ota-tool sign` signs the manifest with your Ed25519 update
   key, over that signed image's SHA-256. For a `-hardened-sb` board it
   needs `--secure-boot-digest` and refuses an image without a valid Secure
   Boot signature by that key, or one not padded the way `harden build`
   pads it:

```sh
cargo run -p asterism-ota-tool -- sign --key ~/asterism-ota.pem --board e290-hardened-sb \
    --version 0.2.0 --secure-boot-digest firmware/hardening.local/secure-boot-key-digest.bin \
    --image firmware/target/hardened-release-secureboot/xtensa-esp32s3-espidf/release/asterism-e290-signed.bin \
    --manifest out.manifest --package asterism-e290-hardened-sb-ota.bin
cargo run -p asterism-ota-tool -- verify --public ~/asterism-ota.pub.pem --board e290-hardened-sb \
    --running 0.1.0 --secure-boot-digest firmware/hardening.local/secure-boot-key-digest.bin \
    --package asterism-e290-hardened-sb-ota.bin
```

On the board the Ed25519 checks above run first, as on every board; then,
when the image has been written, ESP-IDF (`esp_ota_end`) checks its Secure
Boot signature against the key digest in the board's eFuses and refuses it
before the slot can be selected. An image signed only with your update key,
or a package made with the override, therefore cannot install on a Secure
Boot board either. `verify` with `--secure-boot-digest` makes that check
on your computer (`asterism_plugin_ota::secure_boot`, the same RSA-PSS
check, tested against images signed by `espsecure`). `body` and `attach`
take `--secure-boot-digest` too.

An update never replaces the bootloader: it stays the one `harden apply`
flashed. **Verified on hardware (2026-12-19):** a Nanit in release mode with
Secure Boot installed such an update from the one-shot `ota_url`: ESP-IDF
checked the image's Secure Boot signature against the board's eFuses before
selecting the slot, the board restarted on it (its boot log shows the new
image's ELF hash) and kept it across restarts. `sign` refused the same build
without a Secure Boot signature.

## The web UI's Firmware page

Logged in, with the admin password changed, the page shows the running
version and app slot, the board's **hardening** (*Off*; *Flash
encryption*, with Secure Boot named as off and opt-in; or *Flash
encryption and Secure Boot*: hardening is never on by default, so the page
says when it is not), the update in progress (it refreshes itself), and
says plainly that an update starts only when no call or link is up and
that the node takes no new calls or links until it ends (an update not
finished within 15 minutes is abandoned, and the page shows that as a
failure). While an update or a Bluetooth onboarding window (boards with
Bluetooth) holds the
maintenance lock, the status page says the node is not taking new calls
and why. The page offers:

- **Install from a file**: an update package (`…-ota.bin`). The browser
  sends the file as the request body with the session's CSRF token in the
  `X-CSRF-Token` header; the board checks the session, the token, the
  password gate and the declared size **before it reads the first byte**,
  then streams the body into the slot in 16 KB pieces (it is never held
  whole). The page shows how much has been sent. If the package is older,
  the page says so and offers **Install the older version**. If an update
  is already installed and waiting for a restart, the upload is refused
  before its body is sent on, and the browser asks whether this file should
  replace it. The upload runs on its own worker (ESP-IDF's async request
  API), not on the web server's task, so pages keep loading while it
  streams, and a second upload started meanwhile is answered at once (409,
  "an update is already being uploaded or fetched"). Everything that needs
  no body (login, CSRF token, password gate, size, another update running
  or waiting) is checked before the body: a refused request is answered at
  once and its connection closed without reading the body (a client still
  sending may see the connection reset after the answer). An accepted
  upload that stops early is answered first, then at most 64 KB (2 s) of
  what is still in flight is read before the connection is closed.
  Because a browser that is still sending cannot read such an early answer,
  the page first sends only the file's first 264 bytes (the signed manifest
  and the image header with its version), its size and the confirmation
  flags to `/firmware/check`. The board answers exactly what the upload
  would (the same checks on the same bytes: login, password, size, update
  running or waiting, key, signature, board, version, version match), and
  the page shows the reason or asks for the confirmation; only then does it
  send the file. The check is advisory: the upload makes every check again.
  If the answer to the upload itself is lost, the page shows the board's
  last result instead. Without JavaScript the upload form is not shown.
- **Fetch and install**: the latest release from GitHub, with an "install
  it even if it is older" box. See the note on releases under
  [Automatic updates](#automatic-updates-off-by-default).
- **Automatic updates**: on or off, with what it contacts. Takes effect at
  once.
- **Unsigned image (override)**: folded away, with a warning, its own
  confirmation box and a second confirmation in the browser.

While the password is the default the page shows only the version, the
state and how to unlock updates; the board refuses every update request
from the web UI on its own as well (`asterism_plugin_ota::authorize`, with
the web UI's one gate, `WebUi::gate`).

## The override

A logged-in admin (password changed) can confirm the override on the
Firmware page to install an image that is unsigned (a bare `app.bin`) or signed with a
different key. The board still checks the board id (when there is a
manifest), the chip, the size and the hash, and the self-test and rollback
still apply; a bare image has no version, so it also needs the downgrade
confirmation.

The risk: with the override you are trusting the file, not a key. Anyone who
can get you to upload a file, or who has your admin password, can run their
own code on the board, with your Wi-Fi passphrase and node password. Use it
only for images you built yourself. Unattended updates and `ota_url` never
use it.

## Automatic updates (off by default)

With automatic updates on, the board checks once a day (first 15 to 75
minutes after it starts, then every 23 to 25 hours, at a random time so
boards do not all ask at once). It installs a release only if it is newer,
signed with the board's key and for this board, and only when no call is
up; it restarts into it when no call is up, and the self-test and rollback
apply as always.

What it contacts: `https://github.com/pid1/asterism/releases/latest/download/asterism-<board>-ota.bin`,
which redirects to GitHub's file host (`*.githubusercontent.com`). Only
`https://`, only those hosts, certificates checked against ESP-IDF's CA
bundle. It downloads the manifest first and stops after 184 bytes if the
release is not newer.

Releases contain only the generic ESP32-S3 package
(`asterism-esp32s3-generic-ota.bin`). On the E290, Nanit and MagTag builds, "Fetch and install" and automatic updates find
nothing: install packages you signed yourself.

With automatic updates off (the default), the board never contacts GitHub
on its own: only when an admin presses "fetch the latest release". The
setting lives in the board's NVS (`ota` namespace) and is reset to off when
you re-provision.

## Memory

Measured on an E290 with the display on: 97.1 KiB static plus 173 KiB of
heap, 270.1 KiB of internal RAM in use at the peak of an upload, under the
280 KiB budget. The `ota` thread used at most 5.5 KB of its 12 KB stack
(6804 bytes least free).

The web UI adds, during an upload, one 16 KB read buffer (in PSRAM) and
a few hundred bytes of request state; its server task's stack is in PSRAM.

Static internal RAM grows by 280 bytes (131 312 to 131 592 bytes for the
generic build: IRAM, DRAM data and BSS); the app image by about 140 KB
(1.35 to 1.50 MB of the 3 MB slot; the MagTag's slots are 1984 KiB).
Nothing runs between updates. During an update a transient `ota` thread
holds a 12 KB stack in internal RAM (flash writes need it there; its least
free stack is logged after each update and on the status line). The
manifest's Ed25519 check, the deepest code, runs on its own short-lived
thread with a 12 KB stack in PSRAM, and the pieces of an upload queued for
the slot writer (16 KB each, at most three) are in PSRAM too. A fetch adds
the HTTP client's 4 KB receive and 2 KB request buffers (internal) and a
TLS session whose mbedTLS buffers (about 40 to 50 KB) are in PSRAM
(`CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC`). All of it is freed when the update
ends.
