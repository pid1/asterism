# Bluetooth LE onboarding

A board can be set up from a phone or laptop over Bluetooth LE instead of
USB: the client writes the same settings `provision` writes (Wi-Fi, node
number, node password and so on), the board checks them with the same rules,
stores them in NVS and restarts, and the client then reads back whether Wi-Fi
joined and whether AllStarLink registration worked.

This page is the profile: enough for anyone to write a client. Three clients
exist today:

- the **setup page**, [`docs/setup/index.html`](setup/index.html): one static
  page using Web Bluetooth, for Chrome and Edge on Android, Windows, macOS,
  Linux and ChromeOS;
- the **reference client**, `firmware/tools/ble_onboard.py` (Python, bleak),
  for testing;
- `crates/asterism-ble-onboard`'s `fake-peripheral` example, the firmware's
  own state machine behind a pipe, for testing clients without a board.

**iPhone and iPad:** Safari has no Web Bluetooth, so the setup page cannot
work there. Use a native app (Pocket Shack's onboarding is planned) or
provision over USB ([installation](installation.md)).

Status: implemented in the E290, generic ESP32-S3 and Nanit builds
(`asterism-plugin-ble-onboard` on NimBLE). The MagTag has no Bluetooth:
set it up over USB ([installation](installation.md)). The profile,
validation and state machine are unit-tested on the host, and the reference
client and setup page were run against the fake peripheral.

Verified on hardware (E290 with the display, 2026-12-03, with
`ble_onboard.py` on macOS as the client):

- a scan finds the board (`Asterism-XXXX`); Info reads without pairing and
  shows no passkey;
- passkey pairing with LE Secure Connections; a wrong passkey is refused
  (SMP "confirm value failed"), and the board recovers and advertises
  again; no bond is kept (a new passkey on every connection);
- a paired client reads Status and can close the window; a window that
  times out closes after 300 s and gives back all its memory;
- a long press opens a window on an idle running node and is refused while
  a call is up; new calls are refused during a window and accepted after;
- first-time setup on an erased board: the settings and admin password
  sent, applied with Bluetooth off, the restart, the window after it, a
  second pairing and Wi-Fi connected;
- the admin password set over Bluetooth logs in to the web UI and survives
  a later `provision`;
- no passkey digits, Wi-Fi passphrase or admin password in any log or in
  the client's output;
- internal RAM within budget (see [Radio and memory](#radio-and-memory)).

Not verified yet:

- a power cut during an apply;
- the window closing after five failed pairings;
- the [setup page](setup/index.html) in Chrome (Web Bluetooth);
- boards without a display (the generic build, the E290 without
  `display`): Just Works pairing and admission by a button press;
- `ble_boot_window` on the generic board;
- the passkey on the Nanit's clock, and its top button.

Limits:

- **About 25 seconds to type the passkey.** Pairing gives 30 s from the
  passkey request. On the E290, drawing the passkey on the e-ink screen takes
  about 0.5 s of them, or 3.3 s when a full refresh is due. Have the board's screen in view
  before you connect.
- **The reference client on macOS** needs a Bluetooth usage description
  from the app it runs under: run it from a terminal app that has one
  (macOS asks for Bluetooth permission the first time); under an app
  without one it cannot use Bluetooth.

Known, cosmetic:

- the log has no `onboard: staged node_number` line, though the field is
  staged and written;
- the client's list of configured fields leaves out `web_admin_password`.

## When the board listens

Bluetooth is off, not initialised and holding no memory, except during an
**onboarding window**:

| Situation | Window |
|---|---|
| No usable settings (a new or erased board) | From boot until it is set up |
| A configured board, after a **long press** (3 s) on its button, **while no call, link or call setup is up** | 5 minutes |
| `ble_boot_window = "true"` (off by default), after every power-on | 5 minutes |
| After settings were applied (the board restarts) | 5 minutes, to read the result |
| Five failed pairings in one window | The window closes |
| Client sends Close (on a configured board) | The window closes |

The window's 5 minutes run from when it opened; a long press during it
starts them again. A long press while a call or link is up opens nothing:
the board logs `onboard: long press refused: a call or link is up; try
again when the node is idle` (the E290's screen shows nothing new; a message
scene would need new display work). Hang up, then press again. The same
goes while a firmware update or a web UI save is running. First-time setup
is unaffected: a board that is not set up has no calls, and its window is
open from boot.

**While a window is open the node refuses new calls and links** (a caller
gets a REJECT saying maintenance is in progress; `*3` and `*2` fail), so an
onboarding session is never cut short and Bluetooth's memory never comes
out of a call. The status line says `maintenance: a Bluetooth onboarding
window in progress; new calls and links refused`, and the board logs
`window closed; new calls and links are accepted again` when it ends. A
window opened at power-on (`ble_boot_window`, or after an apply) does the
same for its 5 minutes. No firmware update and no web UI settings save
runs during a window. `ble_boot_window` is for boards with no usable button (a
generic board with no `button_gpio`).

Buttons: the Heltec E290 uses its second built-in button, **GPIO21** (not
BOOT). The generic build has no button unless `button_gpio` is provisioned
(any GPIO allowed for the status LED, or GPIO0, the BOOT button on most
boards; wired to ground, read with the internal pull-up). The Nanit uses
its top button, **GPIO0**; held while power comes on, it enters ROM
download mode instead.

**What the board shows while a window is open** (on a configured board; a
board that is not set up keeps its *Not provisioned* screen): the E290
(display build) switches to a *Bluetooth setup* screen with the name it
advertises, such as *Connect to Asterism-1A2B*, within about a second of
the window opening, and back to its status when it closes. The Nanit's
clock shows `bLE` and its lamp is blue for the whole window. While a client
pairs, both show the passkey instead. When an apply starts saving the
settings, the E290 shows *Settings saved, Restarting with them* and the
Nanit `donE` with a green lamp, until the board restarts (it waits about
1.5 s for the screen).

![The Bluetooth setup screen](images/display/bluetooth-setup@3x.png)

## Pairing

LE Secure Connections only, no legacy pairing, **no bonds kept**: every
connection pairs again, and nothing about a client is stored on the board.
One connection at a time.

- **Boards with a display** (the E290 built with `--features display`, and
  the Nanit): the board shows a **6-digit passkey** and the user types it
  into the client. The E290 draws it on its screen; the Nanit's clock
  scrolls it as `PAIr 123456` (passkey entry, MITM-protected). A new random
  passkey is drawn for every pairing attempt. Only an authenticated link may write settings
  or read the full status.

  ![The passkey screen](images/display/passkey@3x.png)

- **Boards without a display** (the generic build, the E290 without the
  display feature): pairing is "Just Works", which **any device in radio
  range can also complete**. A paired link may write settings only after a
  **physical button press admitted it**: the long press that opened the
  window, or a short press on the button while the window is open. One
  press admits one client; once it disconnects, the next needs another
  press. A board without a button counts the power-on (or the restart after
  an apply) that opened its window as that press, so the first client to
  pair after it is admitted.

  **This is weaker than the passkey.** Just Works has no protection against
  an attacker in radio range during the window: someone nearby who connects
  before you, or who sits in the middle of your connection, can read what
  you send (including the Wi-Fi passphrase and node password) or write their
  own settings. The press narrows the time to the moment you are standing
  at the board; it does not authenticate your phone. Open windows only
  where nobody you do not trust is within Bluetooth range (tens of metres),
  and check the result.

## The GATT profile

One primary service. All UUIDs share the base
`4937xxxx-a708-4ebb-a954-3b93f46381c4`:

| Name | UUID | Properties | Security |
|---|---|---|---|
| Service | `49370001-a708-4ebb-a954-3b93f46381c4` | | |
| Info | `49370002-a708-4ebb-a954-3b93f46381c4` | read | none: readable before pairing |
| Setting | `49370003-a708-4ebb-a954-3b93f46381c4` | write (with response) | encrypted; authenticated on passkey boards |
| Control | `49370004-a708-4ebb-a954-3b93f46381c4` | write (with response) | encrypted; authenticated on passkey boards |
| Status | `49370005-a708-4ebb-a954-3b93f46381c4` | read, notify | encrypted; authenticated on passkey boards |

The board advertises the service UUID, with the name `Asterism-XXXX` (the
last two bytes of its Bluetooth address) in the scan response. The board
does not ask to pair on connect, so reading Info shows no passkey: a client
that reads Status or writes before pairing gets ATT error 0x05
(Insufficient Authentication), which makes the client's stack pair (macOS
and Android then ask for the passkey). Allow a minute for that first
protected read: `ble_onboard.py` waits up to 60 s for the person to type
the passkey. The board's own limit is shorter: about 25 s from the passkey
appearing on its screen (see Limits above).

The preferred ATT MTU is 185. Values longer than one write are sent in
pieces (see Setting), so any MTU works.

### Records (Info, Status)

Info and Status are lists of TLV records: one byte **tag**, one byte
**length**, then that many bytes. **Clients must skip tags they do not
know**; new records get new tags and do not change the version. A record
that runs past the end of the value ends the list (a notification may be cut
to the MTU: read the characteristic for the whole value).

### Info (read, no pairing needed)

| Tag | Value |
|---|---|
| 0x01 | u8: **profile version**, 1 |
| 0x02 | UTF-8: firmware version |
| 0x03 | UTF-8: board name |
| 0x04 | u8: pairing, 1 passkey on the display, 2 button press |
| 0x05 | u8: 1 if the board has a working configuration |
| 0x06 | field ids this board accepts, one byte each |

The **version** changes only for an incompatible change. A client must stop
and ask for an update when it sees a version it does not know; it must not
refuse a known version because of unknown tags or fields.

### Setting (write only)

`[field id][op][value…]`, one field per write:

- op 0 **set**: replace the staged value;
- op 1 **append**: add to the staged value (for values longer than one
  write: send a set, then appends; clients use pieces of 180 bytes or less);
- op 2 **clear**: remove the key when applied (back to its default; no value
  bytes). Required fields cannot be cleared.

Values are UTF-8 text exactly as written in `firmware/secrets.toml`: `4569`
for a port, `true` or `false` for a switch, `1999,2000` for a list.

| Id | Field (`secrets.toml` key) | NVS key | Notes |
|---|---|---|---|
| 0x01 | `wifi_ssid` | `wifi_ssid` | required; at most 32 bytes |
| 0x02 | `wifi_pass` | `wifi_pass` | required (`""` for an open network); 8 to 64 bytes; **secret** |
| 0x03 | `node_number` | `node_number` | required; 1 to 10 digits |
| 0x04 | `node_password` | `node_password` | **secret** |
| 0x05 | `iax_port` | `iax_port` (u16) | 1 to 65535 |
| 0x06 | `callsign` | `callsign` | |
| 0x07 | `web_admin_password` | `webui_admin` | the LAN web UI's admin password; **secret**. Checked on apply against the web UI's policy (8 to 128 characters, one line, not the default: code 3 for the length, 7 for the default) and stored only as the web UI's record (`asterism_plugin_webui::password::set_admin_password` with a fresh random 16-byte salt: salted PBKDF2-HMAC-SHA256, never plaintext). Clear is refused (code 10): going back to the default takes `provision --reset-admin-password` over USB |
| 0x10 | `link_allowlist` | `link_allow` | comma-separated node numbers |
| 0x11 | `nodes` | `nodes` | static node table, `node=ip:port`, at most 16 |
| 0x12 | `dns_domain` | `dns_domain` | |
| 0x13 | `allow_same_nat` | `same_nat` (u8) | `true`/`false` |
| 0x20 | `status_led_gpio` | `status_led_gpio` (u8) | generic build only |
| 0x21 | `button_gpio` | `button_gpio` (u8) | generic build only |
| 0x22 | `ble_boot_window` | `ble_boot_window` (u8) | `true`/`false` |

Not exposed over Bluetooth: everything else `provision` writes is USB
only, including client accounts (`[[client]]`, and the older
`test_client_*` keys), `inbound_allow`, `inbound_deny`, `startup_link`,
`startup_link_mode`, `echo_test`,
`announce`, `announce_mode`, `webui`, `ota_url`, `ota_allow_older` and
`volume`.

Secrets are write-only: no characteristic ever returns them, they are never
notified and never logged; Status says only whether each field is set. The
firmware zeroes its copy of each write buffer after use.

Writes are **staged in RAM** and checked only for what can be checked alone
(known field, this board takes it, at most 1000 bytes per value and 4096
staged in all, one line, UTF-8). Nothing is stored until Apply. If the
connection drops, everything staged is discarded.

### Control (write only)

One byte:

| Command | Effect |
|---|---|
| 1 **Apply** | Merge the staged fields into the stored configuration and validate the result as a whole with the rules of `firmware/tools/provision.py`. If it passes, the write succeeds and Status says "applied"; 2 s later the board turns Bluetooth off (the connection ends), writes the settings to NVS and restarts, then opens a 5-minute window. If the flash write fails, nothing is applied: Bluetooth comes back for the rest of the window and Status shows error 13 to the next client |
| 2 **Discard** | Drop the staged fields |
| 3 **Close** | End the window: Bluetooth off (on a board that is not provisioned, only this connection ends) |

Apply is atomic as far as NVS allows. NVS has no multi-key transactions, so
the board first erases `wifi_ssid`, writes the changed keys, and writes
`wifi_ssid` last. If power fails part-way, the board finds no `wifi_ssid` at
the next boot, treats itself as not provisioned and opens a window, instead
of running on a mix of old and new settings.

### Status (read, notify)

Readable once paired. A link that is paired but not admitted (a button
board before the press) sees only tags 0x10 to 0x15.

| Tag | Value |
|---|---|
| 0x10 | u8 session: 0 waiting for a button press, 1 ready, 2 applying (not seen by clients: Bluetooth is off while the board writes), 3 applied (accepted; written to flash with Bluetooth off, then the board restarts) |
| 0x11 | `[code, field id]`: the last refused write or apply (field 0: none) |
| 0x12 | UTF-8: that refusal for people, e.g. `wifi_pass must be empty or 8 to 64 bytes` (names keys, never values) |
| 0x13 | field ids staged and not yet applied |
| 0x14 | field ids the stored configuration has (secrets too: only that they are set) |
| 0x15 | u16 LE: seconds until the window closes; 0xFFFF until set up |
| 0x20 | u8 Wi-Fi: 0 not configured, 1 joining, 2 connected, 3 failed |
| 0x21 | u16 LE: ESP-IDF's reason for the last failed join (`wifi_err_reason_t`; 15, 202 and 204 usually mean a wrong passphrase, 201 that the network was not found) |
| 0x22 | 4 bytes: the board's IPv4 address on the LAN |
| 0x30 | u8 registration: 0 off (no node password), 1 pending, 2 registered, 3 failed |
| 0x31 | u8: registration failure, 1 server unreachable, 2 refused |
| 0x32 | 4 or 16 bytes: the address the registration server saw |
| 0x33 | u16 LE: the port the registration server saw |

A notification means Status changed; its payload is the new value (cut to
the MTU if longer). Subscribe and read, or poll.

### Errors

A refused write returns ATT error **0x80 + code**, and Status 0x11 and 0x12
say which field and why:

| Code | Meaning |
|---|---|
| 1 | missing |
| 2 | too long |
| 3 | length out of range |
| 4 | bad format |
| 5 | out of range (number, GPIO) |
| 6 | needs its partner key |
| 7 | reserved name |
| 8 | more than one line |
| 9 | not on this board |
| 10 | required, cannot be cleared |
| 11 | unknown field id |
| 12 | conflict (button and LED on one GPIO) |
| 13 | writing to flash failed; nothing was applied (Status only, after reconnecting; write the settings again) |
| 14 | malformed write |
| 15 | nothing to apply |
| 16 | this link may not change settings (no passkey pairing, or no button press yet) |
| 17 | busy: applied, restarting |

Web Bluetooth does not report ATT error codes to the page, so the setup
page reads Status after a refused write.

### A session

1. Scan for the service UUID; connect; read Info; check the version.
2. Pair (passkey from the board's screen, or press its button when Status
   says 0x10 = 0).
3. Write each setting; send Apply.
4. On a refusal, read Status 0x11/0x12, fix the field, write it again and
   Apply again (the other staged fields are kept).
5. After "applied", the board restarts. Reconnect (pair again: no bonds are
   kept) and read Status until Wi-Fi is connected or failed and
   registration is no longer pending.

## The setup page

[`docs/setup/index.html`](setup/index.html) is one file with no external
fonts, scripts or analytics; it talks only to the board. Web Bluetooth needs
a secure context, so it must be served over https (or opened from
localhost). The suggested home is **GitHub Pages from this repository's
`docs/` folder** (the page would then be at `/setup/` under the project's
Pages address). Pages is not enabled: that is the maintainer's decision.

To try it without a board:

```sh
cargo build -p asterism-ble-onboard --example fake-peripheral
python3 firmware/tools/ble_fake_peripheral.py --button   # then open http://localhost:8732/
```

## The reference client

```sh
python3 -m venv .venv
.venv/bin/pip install -r firmware/tools/requirements-ble.txt
.venv/bin/python firmware/tools/ble_onboard.py scan
.venv/bin/python firmware/tools/ble_onboard.py setup [--address A] [--secrets firmware/secrets.toml]
.venv/bin/python firmware/tools/ble_onboard.py status
.venv/bin/python firmware/tools/ble_onboard.py close
```

Settings come from the secrets file and, for required ones missing on a new
board, from prompts (secrets hidden); never from the command line. Pairing
is left to the operating system: on macOS and Windows it shows a dialog for
the passkey; on Linux run `bluetoothctl` (with its default agent) in another
terminal to answer it. On macOS run it from a terminal app that has
Bluetooth permission (it needs that app's Bluetooth usage description).
Have the board's screen in view before you connect: there are about 25
seconds to type the passkey.

## Radio and memory

- **Coexistence.** Wi-Fi and Bluetooth share one radio; ESP-IDF's software
  coexistence (`CONFIG_ESP_COEX_SW_COEXIST_ENABLE`) splits air time between
  them while both run. To keep the node's 20 ms audio intact: Bluetooth runs
  only during a window; the board advertises every 200 to 250 ms rather than
  the usual 20 to 100 ms; once connected it asks for a 50 to 100 ms
  connection interval; the Bluetooth controller and host tasks are pinned to
  core 0 (with Wi-Fi), never core 1 where the node thread runs; and a
  session moves only a few hundred bytes. A window opens only on an idle
  node and new calls are refused while it is open (verified on the E290),
  so Bluetooth and a call never share the radio.
- **No power saving**: Bluetooth modem sleep is off
  (`CONFIG_BT_CTRL_MODEM_SLEEP=n`), as Wi-Fi's is.
- **NimBLE minimal**: peripheral only, one connection, no GATT client, no
  scanning, no direct test mode, small buffers (MTU 185, 8+8 mbufs),
  security manager with Secure Connections only; the host's allocations in
  PSRAM (`CONFIG_BT_NIMBLE_MEM_ALLOC_MODE_EXTERNAL`).
- **Controller code in flash** (`CONFIG_BT_CTRL_RUN_IN_FLASH_ONLY`): saves
  about 19 KiB of IRAM, which on the ESP32-S3 is internal heap. The cost: a
  Bluetooth link may stall or drop while flash is being erased (an NVS
  write), which during onboarding means a reconnect.
- **Static RAM** (from `ram_report.py` on the release ELF): the generic
  build went from 128.2 KiB to 132.9 KiB (+4.7 KiB: IRAM +2.4, DRAM +2.2)
  when onboarding was added. The E290 with the display was 101.6 KiB
  after the RAM work of December 2026, and is 134.8 KiB since 2026-12-18, when
  Wi-Fi moved to IRAM for speed. The figures below are from before that, and
  so is the 280 KiB budget they are compared with.
- **Measured in the attended session** (E290 with the display, 2026-12-03):
  the lowest free internal RAM with a window open, over a paired client, a
  start on a running node, an apply and a stop, was 273.6 to 274.6 KiB in
  use of the 280 KiB budget; with no window, 264.6 KiB under a link and two
  clients. The notes below are how it got there.
- **Heap while a window is open.** Measured on the E290 (2026-12-01, idle
  provisioned node, no client): NimBLE start took 29 KiB internal and
  14 KiB PSRAM, and 35 KiB internal was held while the window was open (the
  start plus the `onboard` thread's 6 KiB stack). Since then, as little as
  possible stays internal:

  | What | Where now | Internal RAM saved while open |
  |---|---|---|
  | `onboard` thread stack (6 KiB) | PSRAM; reading NVS, starting Bluetooth before Wi-Fi has started (the PHY's first enable may load its calibration from NVS), the apply's NVS writes and the restart run on a short-lived `onboard-io` thread with a 6 KiB internal stack, only for those moments. Starting Bluetooth on a running node (Wi-Fi up, PHY on) and stopping it touch no flash and run on `onboard` itself, so no internal stack overlaps controller init or de-init | 6 KiB |
  | NimBLE host task stack (4 KiB) | PSRAM: the firmware starts the host thread itself instead of `nimble_port_freertos_init` | 4 KiB |
  | Bluetooth 5 features (extended advertising, 2M and coded PHY) | off (`CONFIG_BT_NIMBLE_50_FEATURE_SUPPORT=n`), also in the controller | not measured; expected under 2 KiB |
  | Filter accept list (12 to 1), connection re-attempts, signed writes, sample services | off | under 0.5 KiB, mostly code |

  Measured on the E290 after these changes (2026-12-02, no client):
  Bluetooth start 24 KiB internal and 20 KiB PSRAM, about 25 KiB held while
  open, lowest free internal RAM during start and the open window
  101.6 + 173 = 274.6 KiB of the 280 KiB budget (that low point is the
  start, when the `onboard-io` thread and Bluetooth's allocations
  overlap). Stopping Bluetooth then cost another 7 KiB (281.6 KiB): it ran
  on a new `onboard-io` thread while everything Bluetooth held was still
  allocated.

  Since then, no internal stack overlaps Bluetooth after it has started:

  - **Stop** runs on the `onboard` thread (PSRAM), so the only extra at
    stop is what de-initialising allocates (about 1 KiB measured before).
  - **Apply** is two steps: the board accepts and validates the settings
    and answers "applied" while Bluetooth is up, then 2 s later turns
    Bluetooth off (freeing its memory) and only then writes NVS (and, for
    an admin password, runs the KDF) on `onboard-io`.
  - The least free stack of `onboard`, `onboard-io` and `nimble_host` is
    logged when Bluetooth goes off and after an apply, to size the
    `onboard-io` stack from.

  Expected lifecycle low point, no client: the start, 274.6 KiB as
  measured (5.4 KiB under budget); open about 269; stop about 270; apply
  writes with Bluetooth off (well under). A connected, paired client
  should add 1 to 3 KiB internal (below), so about 272 with a client.

  What a connected, paired client should add, to compare with the
  attended measurement: in the controller, the connection uses one of the
  two activity slots allocated at start (no new allocation) and ACL
  transmit buffers allocated per packet and freed when sent
  (`CONFIG_BT_CTRL_BLE_STATIC_ACL_TX_BUF_NB=0`), a few hundred bytes at a
  time; link-layer encryption state lives in the slot. In the host,
  connection, ATT, GATT and SMP state, including the P-256 key pair and
  Diffie-Hellman for LE Secure Connections, come from NimBLE's pools or the
  host thread's stack, all PSRAM. In the firmware, settings a client
  stages are small Rust allocations, which go to internal RAM (ESP-IDF
  puts allocations under 16 KiB there): typically under 0.5 KiB, at most
  4 KiB (the staging limit). Expected: +1 to 3 KiB internal, more only
  with very long staged values.

  What cannot move: the controller allocates its own state and buffers in
  internal, DMA-capable RAM (`BLE_CONTROLLER_MALLOC_CAPS`), and its task
  stack (3.5 KiB, `ESP_TASK_BT_CONTROLLER_STACK`) is fixed by ESP-IDF;
  `CONFIG_BT_CTRL_BLE_MAX_ACT` is already 2 (one advertising set, one
  connection, 828 bytes each), the least that serves a connection; the
  FreeRTOS queues, semaphores and timers NimBLE creates are small. NimBLE's
  own pools (mbufs, HCI event and ACL buffers, GATT tables, the 4 KiB
  `CONFIG_BT_NIMBLE_HOST_TASK_STACK_SIZE` no longer used) are in PSRAM
  already (`CONFIG_BT_NIMBLE_MEM_ALLOC_MODE_EXTERNAL`), so their counts,
  the MTU and the bond and CCCD counts (1 each) do not touch internal RAM.
- **After the window**: `nimble_port_stop` and `nimble_port_deinit` free the
  host and controller heap, and the `onboard` and host threads exit: they
  run only while a window is open. What stays: on boards with a button,
  the `onboard-btn` thread that samples it every 20 ms (3 KiB stack in
  PSRAM; only its task control block, a few hundred bytes, is internal).
  The static part cannot be released without giving up later windows
  (`esp_bt_controller_mem_release` is one-way).

## Code

| Path | What |
|---|---|
| `crates/asterism-ble-onboard` | UUIDs, encodings, validation, staging and the plan, the window and pairing state machine, button debouncing; host-tested |
| `firmware/asterism-plugin-ble-onboard` | NimBLE glue (GATT table, GAP events), NVS read and commit, the `onboard` thread (only during a window) and the `onboard-btn` button sampler |
| `crates/asterism-ble-onboard/tests/validation-vectors.txt` | Cases run through both the Rust validator and `provision.py` |
| `firmware/tools/ble_onboard.py` | Reference client |
| `firmware/tools/ble_fake_peripheral.py` | The setup page against the fake peripheral |
| `docs/setup/index.html` | The setup page |
