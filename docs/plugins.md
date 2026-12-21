# Plugins

A plugin is a crate that implements a trait from `asterism-core` and is
linked in at build time. Every plugin listed here is `no_std` + `alloc`, builds for the host and the ESP32, and is meant to
build for `wasm32v1-none` too (no CI check covers that).

| Crate | Trait | What it does |
|---|---|---|
| `asterism-plugin-auth-iaxclient` | `Auth` | Named IAX2 clients with MD5 challenge/response (ASL's `[iaxclient]`) |
| `asterism-plugin-auth-asl-public` | `Auth` | AllStarLink web-transceiver logins (`allstar-public`), checked by an external token service |
| `asterism-plugin-auth-asl-node` | `Auth` | Inbound node links (user `radio`), source IP checked against a `NodeLookup` |
| `asterism-plugin-lookup-asl-dns` | (`NodeLookup` building blocks) | Parser and TTL cache for AllStarLink DNS node records |
| `asterism-plugin-reg-asl-http` | (none; the platform does the HTTPS POST) | HTTPS node registration without the I/O: the request body, the reply parser and the retry schedule |
| `asterism-plugin-statpost` | (none; a status snapshot and events in, report URLs out; the platform does the HTTP GET) | Status reports to the AllStarLink stats service (ASL3's statpost) without the I/O: the request, built as app_rpt builds it, its schedule and its totals. Off unless the owner sets `statpost`; in `asterism-host` (`[statpost]`, a local receiver only) and every board's firmware. See [below](#statpost-status-reports) |
| `asterism-plugin-display-status` | (none; a status snapshot in, a framebuffer out) | The status screen for a 296 × 128 1-bit panel and the e-ink refresh policy |
| `asterism-plugin-announce` | `announce::Voice` | Announcement audio: speech from a phrase bank, tones and CW without one |
| `asterism-plugin-codec-adpcm` | `codec::Codec` | The ADPCM ASL3 sends as IAX2 format 0x20 (Dialogic ADPCM), bit-exact with ASL3, for peers that cannot do μ-law. In `asterism-host` and every board's firmware (cargo feature `codec-adpcm`, on by default) |
| `asterism-plugin-codec-gsm` | `codec::Codec` | GSM 06.10 full rate (IAX2 format 0x2), a port of libgsm, bit-exact with libgsm and ASL3, for peers that cannot do μ-law. In `asterism-host` and every board's firmware (cargo feature `codec-gsm`, on by default; the test-only `codec-bench` feature times it on a board) |
| `asterism-plugin-webui` | (none; an HTTP request in, a response out, through its own `Backend` trait) | The LAN web UI without the HTTP server: LAN-only and Host checks, sessions, CSRF, admin password hashing, settings schema, export and import, HTML pages |
| `asterism-plugin-ota` | (none; bytes in, a verdict out) | Updates without the I/O: the signed manifest, Ed25519 verification, versions, the update session, the post-boot self-test and the auto-update schedule. See [Updates](updates.md) |
| `asterism-plugin-mesh-meshcore` | (none; a LoRa packet in, a message out) | MeshCore channel messages, receive only. In the E290's firmware with `--features mesh`. See [Mesh messages](mesh.md) |
| `asterism-plugin-mesh-meshtastic` | (none; a LoRa packet in, a message out) | The same for Meshtastic, written from its documentation only |
| `asterism-plugin-tts-elevenlabs` | (none; the platform does the HTTPS POST) | ElevenLabs speech as 8 kHz μ-law: the request, the reply and its errors. Used by the mesh listener |
| `asterism-plugin-id-cw` | (none; a callsign in, 20 ms PCM frames out) | Station ID in CW (20 WPM, 800 Hz, −20 dBFS), used by `asterism-radio`. Not in firmware yet: no board has a radio ([Radio](radio.md#station-identification-and-timeout)) |

With no `Auth` plugin the core's `DenyAll` rejects every inbound call.

Board-specific plugins live in the firmware workspace and use ESP-IDF:

| Crate | Board | What it does |
|---|---|---|
| `firmware/asterism-plugin-display-e290` | Heltec Vision Master E290; its driver layer also on the MagTag | Drives the e-ink panel (SSD1680) with `asterism-plugin-display-status`; behind the `display` feature of `asterism-e290`, off by default. The MagTag's IL0373 driver (`firmware/asterism-magtag/src/il0373.rs`) reuses its `EPaper` layer. Verified on the E290, full and partial refreshes |
| `firmware/asterism-plugin-webui-esp32` | every board | Serves `asterism-plugin-webui` with ESP-IDF's `esp_http_server` on port 80; stores settings in NVS as `provision` does; on unless `webui = "false"`; verified on the E290 |
| `firmware/asterism-plugin-ota-esp32` | every board | Writes updates into the inactive app slot, runs the self-test and rollback, fetches releases, and the opt-in daily update; the API the web UI calls. Verified on the E290, except automatic updates and fetching a release |
| `firmware/asterism-plugin-ble-onboard` | E290, generic ESP32-S3 and Nanit (not the MagTag: no Bluetooth) | Bluetooth LE onboarding on NimBLE: the GATT server, the button, NVS commits; the profile, validation and state machine are in the host-tested `crates/asterism-ble-onboard` (`no_std` + `alloc`). See [Bluetooth LE onboarding](ble-onboarding.md); verified on the E290 with the display, not yet on boards without one |

The host tool `crates/asterism-ota-tool` makes keys, signs packages and runs
a board's exact checks on a package (`verify`).

## webui: the LAN web UI

`asterism-plugin-webui` holds everything about the [web
UI](configuration.md#the-web-ui) that does not depend on a platform, so it is
tested on a laptop and behaves the same everywhere. The platform parses an
HTTP request into a `Request` (method, target, peer address, `Host`,
`Cookie`, `Origin`, body), calls `WebUi::handle`, and sends back the
`Response`. Through the `Backend` trait it supplies the status, a clock, a
secure RNG, storage for settings (`store`, a list of NVS-style writes) and a
restart.

- `lan`: the source must be private or link-local
  (`asterism_plugin_auth_asl_node::is_lan_address`, the rule of the same-NAT
  check); loopback only where the platform allows it; the `Host` header must
  be an IP address or a local name; a POST's `Origin`, when sent, must be
  this host.
- `password`: PBKDF2-HMAC-SHA256 records
  (`pbkdf2-sha256$iterations$salt$hash`) through a `Kdf` the platform
  provides (pure Rust on the host; the SHA accelerator, sliced, on the
  board), the default password recognised by a constant-time comparison
  with no hashing. A login hashes at most once and a password change at
  most twice (tests count them).
- `session`: the session table (4 sessions) and the login limit (5 wrong
  passwords per device, 20 in all, per 10 minutes).
- `settings`: one schema for the page, validation, NVS writes, export and
  import; a test checks it against `provision.py`'s `KEYS`.
- `html` and `assets`: the pages, a stylesheet and a small script, gzipped
  at build time. `tests/budget.rs` (and `build.rs` for the assets) keeps
  pages and assets within 150 KB; today they are about 17 KB.
- `WebUi::gate`: the one gate (`asterism_plugin_ota::Gate`) shared with
  the update service; firmware update, the override and the auto-update
  setting are refused while the admin password is the default.
- `update`: the `Updater` trait the platform's update service implements
  (`Backend::updater`), and the streaming upload route:
  `WebUi::authorize_upload` checks session, CSRF token (query or
  `X-CSRF-Token`), gate and size before the body is read, `run_upload`
  streams it in pieces, `WebUi::upload_response` answers. `asterism-host`
  has a stand-in (`webui_ota`) that runs the real update session and
  installs nothing.

- `accounts`: the client accounts of `asterism-device-config` as the
  Accounts page edits them (add with a generated or typed secret, DTMF
  permission, revoke), checked with the device's own `username_problem` and
  `secret_problem`; secrets are write-only.

On a board, `asterism-plugin-webui-esp32` runs the server task at priority
5 on core 0 (the node thread runs at 20 on core 1; on the single-core
MagTag both are on core 0), with its stack and page
buffers in PSRAM; NVS writes run on a short-lived thread with an
internal-RAM stack, as flash writes require. `asterism-host` serves the same
pages with `[webui] enable = true`.

## ota: updates

`asterism-plugin-ota` decides; `asterism-plugin-ota-esp32` moves bytes.
The session takes an update in chunks of any size and hands image bytes to
a `Sink` (the slot) only after the manifest is accepted: right board, fits
the slot, signed with the board's key (or the admin's override), and newer
(or the same, or older with confirmation). The admin gate is a parameter:
the web UI passes `Gate { admin_logged_in, admin_password_is_default }` and
`Options { allow_older, allow_unsigned }`, and the crate refuses every web
UI update while the password is the default.

Every update holds the board's maintenance lock
(`crates/asterism-maintenance`, used through
`asterism_platform_esp32::maintenance`): it starts only when no call, link or
call setup is up, the node refuses new calls and links while it runs, and a
Bluetooth onboarding window or a web UI settings save cannot run at the same
time. Writing therefore never waits for a call.

The board-side API for the web UI (`Ota`): `status()`,
`begin_upload(gate, options)` then `Upload::write(chunk)` /
`Upload::finish()`, `fetch_latest(gate, options)`, `restart(gate)`,
`auto_update()` / `set_auto_update(gate, on)`, and `each_second()` for the
board's main loop. The crate docs list what each returns. How updates
behave, from a user's side: [Updates](updates.md).

## display-status: the status screen

Renders what the node is doing into a 296 × 128, 1-bit framebuffer, and
decides when an e-ink panel should refresh. It does no I/O, so the same
code runs on the board and on a laptop; the screens in
[docs/images/display](images/display/) are rendered from it on a laptop
(`cargo run -p asterism-plugin-display-status --example render-scenes`), and
golden tests compare every scene's framebuffer, byte for byte, with the
copies in `crates/asterism-plugin-display-status/tests/golden/`.

| Part | Shows |
|---|---|
| Top line, large | Callsign (if set) and node number |
| Second line | Registration as a symbol and a word (tick *Registered*, cross *Not registered*, warning sign *No network*), and the node's address on the LAN |
| Links | Each leg as a mode symbol and letter (two arrows and `T` for transceive, one arrow in and `R` for monitor) and its node number or client name; two columns when they do not fit in one, and `+N more` when they do not fit in two |
| Bottom line | `Last heard` and the leg last seen talking (its name only, never how long ago) |
| Bottom right, while the web UI runs | A QR code of the web UI's address (`HTTP://` and the LAN address, upper case so it fits a 21 × 21 code at 3 pixels a module); a phone camera opens the config page. The links and the bottom line stay left of it |

Separate screens say *Not provisioned* (with what to do), *Starting*, *No
Wi-Fi*, *Bluetooth setup* (while an onboarding window is open, with the
name the board advertises) and the pairing passkey. Names too long for their space end in an ellipsis. Text is ProFont
(`profont` crate, MIT) drawn with `embedded-graphics` (MIT or Apache-2.0);
the QR code comes from `qrcodegen-no-heap` (MIT).

Refresh policy (`RefreshPolicy`, unit-tested):

- redraw only when the rendered frame differs from the one on the panel;
- never while any leg is keyed: the refresh waits until all are unkeyed;
- at most one refresh every 5 s on a panel with partial refreshes (30 s
  without them) while the screen stays the same kind
  (link, talker or registration changes on the node screen); a change to
  another kind of screen (the node coming online, Wi-Fi lost) after
  5 s; the Bluetooth passkey appearing or going at once, whatever was
  refreshed before (pairing gives the person 30 s and a full refresh takes
  3.3 s; while pairing is pending the E290 sends the display only the
  passkey screen, so no status change can replace it). Until then the panel
  keeps the last frame, and the next refresh shows the newest status;
- **partial refreshes between full ones** on a panel whose partial refresh
  has been seen to work by eye (the E290 and the MagTag since 2026-12-17,
  issue #98: about 0.5 s and 0.33 s, against 3.3 s and 2.8 s for a full
  refresh with its black and white flash): a full refresh after 30
  partials or 30 minutes, and on its own after 30 minutes if partials are
  on the panel, to clear ghosting. A panel without a verified partial
  refresh gets full refreshes only (`RefreshPolicy::new`). The test-only
  `partial-demo` feature puts a counter in place of the callsign that
  changes every 6 s, to check partial refreshes and ghosting by eye.

The last-heard leg is taken from the snapshots the platform passes in (the
E290 passes one a second), so a keyup shorter than that can be missed.

## announce: announcements

The core's `announce` module decides when an announcement plays and who
hears it; this plugin decides what it sounds like. Both are sans-IO and
`no_std`. The platform installs it with `Node::set_announcer` (in
`asterism-host` and every firmware build behind the `announce` cargo
feature, on by default). Behaviour and settings are in
[Configuration: Announcements](configuration.md#announcements).

Core (`asterism_core::announce`):

- a queue of `Announcement`s (`Status`, `Connected`, `Disconnected`,
  `Failed`) with a target: the requesting leg, or "local" (link changes);
- targeting: `Audience::Local` sends a command's result to the leg that
  sent it and a link change to clients and local legs only, never to a node
  link; `Audience::All` sends everything to every transceive leg;
- a hook in the bridge tick: an announcement starts only after every leg
  has been unkeyed for 1 s, is cut the moment one keys, is dropped after
  15 s of waiting, and at most 10 start a minute. Its frames replace the
  (silent) mix for its targets only, ending with UNKEY like any burst;
- no allocation per frame.

Plugin (`asterism-plugin-announce`):

- `sequence`: announcement to phrases, node numbers one digit at a time;
- `bank`: the phrase-bank container (`ASPB`, version 1): a header, an index
  of (phrase id, offset, length) sorted by id, the μ-law clips, and a
  CRC-32 over index and clips. It is read in place from a byte slice, so a
  memory-mapped flash partition costs no RAM; trailing bytes (erased flash)
  are ignored; anything wrong rejects the whole bank;
- `synth` and `cw`: tones (rising for connected, falling for disconnected,
  three low beeps for failed) and CW at 20 WPM, 800 Hz, -12 dBFS, from an
  integer sine table, with 5 ms ramps;
- `AnnounceVoice`: speaks an announcement when the bank holds every phrase
  it needs, and uses tones and CW otherwise (per announcement, never a mix).
  A status report names node links only; clients are left out (known
  limit: callsigns cannot be spoken from the word list).

On the boards the bank lives in the raw `phrases` partition (256 KiB at
0x620000), written with `flash-phrases` (not on the MagTag: its 4 MB layout
has no phrases partition).

Word list: `crates/asterism-plugin-announce/phrases.txt` (18 phrases: the
digits, "node", "connected", "disconnected", "connection failed", "linked
to", "no links", "monitor", "transceive"). At about 0.5 s a phrase, a bank is
roughly 9 s of audio, about 75 KB at 8 000 bytes a second; 256 KiB leaves
room for slower speech.

Tools:

| Tool | What it does |
|---|---|
| `cargo run -p asterism-plugin-announce --example phrasebank -- build <dir> <bank>` | Packs `<name>.ulaw` or `<name>.wav` clips (8 kHz mono) into a bank, trimming silence |
| `… --example phrasebank -- synth-bank <bank>` | Writes a bank of synthetic clips in one step (the test bank for a board) |
| `flash-phrases <bank>` / `--erase` | Writes a bank into a board's `phrases` partition, or erases it (`firmware/tools/flash_phrases.py`) |
| `… --example phrasebank -- synth <dir>` | Writes synthetic clips (a tone per phrase, not speech), for trying the tools without voice audio |
| `… --example phrasebank -- info <bank>` | Checks a bank and lists its clips |
| `build-phrases --from-asl <dir>` | Builds a bank from a copy of your own ASL3 node's sound files (`firmware/tools/build_phrases.py`) |

## codec-adpcm: ADPCM for peers without μ-law

μ-law is built into the core and is always the node's preference. A codec
plugin implements `codec::Codec` (the IAX2 format bit, the bytes in a 20 ms
frame, and per-leg encoder and decoder state) and is installed with
`Node::add_codec`; the node then offers it after μ-law:

- an inbound NEW is answered with μ-law if its CAPABILITY or FORMAT includes
  μ-law, else with the first installed codec it offers, else REJECTed
  ("Unable to negotiate codec", cause 58);
- an outbound link's NEW names μ-law as FORMAT and lists μ-law and every
  installed codec in CAPABILITY; the node uses whatever the ACCEPT names if
  it has it, and hangs up otherwise;
- a leg in another codec is decoded on arrival into the same μ-law jitter
  buffer as every other leg (so playout and concealment are the same), and
  the bridge's mix is encoded for it per frame. Voice frames in any format
  but the leg's own are acknowledged and dropped.

`asterism-plugin-codec-adpcm` is IAX2 format 0x20 as ASL3 sends it, the
Dialogic ("OKI", `.vox`) ADPCM: 12-bit, 49 steps, 80 bytes per 20 ms, the
earlier sample in the high nibble, state carried across frames. The variant
and its rounding were established from the ASL3 reference VM as a black
box (a capture and its own codec through `file convert`), not from another
implementation's source; the facts are in
[reference/asl3/FINDINGS.md](../reference/asl3/FINDINGS.md#adpcm-iax2-format-0x20).
Its tests reproduce ASL3's encoder and decoder bit for bit, and conformance
scenario COD-01 links the DUT with ASL3 limited to ADPCM both ways and
checks a 1 kHz tone each way.

`asterism-host` installs it (feature `codec-adpcm`, on by default; build
with `--no-default-features --features announce,codec-gsm` to leave it
out). The board firmware installs it too (feature `codec-adpcm`, on by
default).

## codec-gsm: GSM 06.10 full rate

`asterism-plugin-codec-gsm` is IAX2 format 0x2, GSM 06.10 full rate
(RPE-LTP, 13 kbit/s): 160 samples per 20 ms in 33 bytes, packed as libgsm
packs them and Asterisk sends them (the signature nibble 0xD, then the 76
parameters most significant bit first; not the 65-byte WAV49 layout). A
frame without the signature is dropped, as libgsm drops it. One encoder and
one decoder per leg, from the reset state, carried across frames. The node
offers it after μ-law and ADPCM (`asterism-host` installs ADPCM first: better
audio for less CPU where a peer offers both).

The code is a port to Rust of libgsm (Jutta Degener and Carsten Bormann, TU
Berlin), the library ASL3's `codec_gsm` links. libgsm's licence (SPDX
`TU-Berlin-2.0`) is permissive and asks that its notice be kept: it is in
the crate docs (`src/lib.rs`), and `deny.toml` allows that licence for this
crate only. The harness's decoder (`iax2.GsmDecoder`) is ported from the
crate and keeps the notice too.

How bit-exactness is shown (facts in
[reference/asl3/FINDINGS.md](../reference/asl3/FINDINGS.md#gsm-iax2-format-0x2)):

- `reference/asl3/gsm-vectors.py` runs in the ASL3 VM and drives its libgsm
  directly and through ASL3's own `file convert`, which agree. The crate
  reproduces every output bit for bit (`tests/asl3_vectors.rs`): a 1 kHz
  tone, a 32 000-sample test signal (silence, full-scale noise and square
  wave, a sweep, low-level noise, held extremes) and noise plus a tone at
  16 levels, each encoded and decoded, and 1000 random frames decoded.
- `reference/asl3/capture gsm` records ASL3 limited to GSM: the payloads
  ASL3 sent on an IAX2 call playing the tone equal its codec's output for
  that tone, frame for frame, and the crate encodes the same frames; the
  frame it sends for silence on a node link is the crate's too.
- The ETSI test sequences (`Seq01` to `Seq05`): `tests/etsi_sequences.rs`
  runs them when `GSM0610_SEQUENCES` names a directory holding them; they
  are not in the repository. *Not yet run.*
- Conformance scenario COD-02 links the DUT with ASL3 limited to GSM both
  ways and checks a 1 kHz tone each way.

`asterism-host` and the board firmware install it (feature `codec-gsm`, on
by default).

### CPU cost per frame

Eight GSM legs, each encoding and decoding one frame per 20 ms tick, must
fit the tick with room to spare. Measured with `codec-bench` (1000 frames
of a speech-like signal, CPU at 240 MHz, the crate at `opt-level = 3`),
2026-12-18:

| Board | Encode, mean (max) | Decode, mean (max) | 8 legs, mean (slowest) |
|---|---|---|---|
| Heltec Vision Master E290 (ESP32-S3) | 1055 µs (1105) | 371 µs (391) | 57% of the tick (59%) |
| Adafruit MagTag (ESP32-S2, no FPU) | 1197 µs (1251) | 487 µs (524) | 67% (71%) |
| Nanit Light & Sound (ESP32-S3) | 1073 µs (1110) | 369 µs (385) | 57% (59%) |

Before the 240 MHz clock (#115) and the Xtensa-oriented loops below, the
same eight legs took 119% of the tick on the E290 and 146% on the MagTag.
Real calls on the MagTag and the Nanit (two ASL3 nodes linked over GSM,
speech from one passed through the board to the other and played on its
speaker) kept every tick within 1.7 ms (MagTag) and 2.2 ms (Nanit) of time
and left 2.7 and 2.4 KiB of the node thread's 10 KiB stack free. The bench
itself needs about 5.8 KiB of stack, so it runs in a thread of its own.
For scale: on an Apple Silicon Mac (host, release build) encoding and
decoding a frame takes a few microseconds.

The inner loops are written for the boards' Xtensa cores (no SIMD, 14
usable registers, and no saturating arithmetic LLVM emits): the short-term
lattice filters run without branches on 16-bit values held in i32, and
the LTP lag search and the autocorrelation compute three lags per pass
over the samples (`xcorr3`). Each change is plain integer arithmetic
that provably gives libgsm's result; the comments in `src/arith.rs`,
`src/encoder.rs` and `src/short_term.rs` say why. On the host these
forms are somewhat slower than ones LLVM vectorises, which does not
matter at a few microseconds a frame.

To measure on a board (the `codec-bench` feature is test only, on every
board: it runs the timing at boot, before Wi-Fi and the node start, then
boots normally). The E290 is shown; for the MagTag use `flash magtag`. Add
it to the features the board normally runs (for example
`--features display,codec-bench`), and wait at least 10 s after `flash`
before `monitor --reset` (AGENTS.md rule 10):

```sh
ASTERISM_OTA_PUBKEY_FILE=$HOME/asterism-ota.pub.pem \
  devenv shell -- flash e290 --no-provision --features codec-bench
sleep 10
devenv shell -- monitor --reset --seconds 30 --log target/codec-bench.log
grep codec-bench target/codec-bench.log
```

It logs three lines: encode and decode times per frame (minimum, mean and
maximum over 1000 frames of a speech-like test signal,
`timing::test_frame`), and the share of the 20 ms tick eight legs take at
the mean and at the slowest frame, and the most of its 16 KiB thread stack
it used. Flash a normal build afterwards
(`flash e290 --no-provision`). On the host:
`cargo run --release -p asterism-plugin-codec-gsm --example bench`, which
also times encoding and decoding alone in nanoseconds per frame (the
per-frame microsecond clock is too coarse there).

## auth-asl-node: inbound node links

ASL3 places node links as IAX2 user `radio` with no secret (the `[radio]`
stanza of its shipped `iax.conf`). This plugin handles only that username
and accepts a link when:

1. CALLED NUMBER is this node's number;
2. CALLING NUMBER is a node number, not on the deny list, and on the allow
   list if one is set;
3. with `enforce_source_ip` (default on), CALLING NUMBER resolves through the
   node lookup to the IP address the NEW came from. The port is not
   compared (NAT changes it). The one exception is the same-NAT rule below.

**Same NAT** (`allow_same_nat`, default on). Two nodes behind one router
share its public address, so AllStarLink DNS gives the calling node that
address; but a router that does not rewrite the source of NAT-loopback
(hairpinned) traffic delivers the NEW from the caller's LAN address. When
the caller's looked-up address equals *this* node's own public address (as
the registration server saw it; `OwnPublicIp`, set by the platform) and the
NEW comes from an RFC 1918 private or link-local address, the link is
accepted. Loopback, CGNAT (100.64/10) and public sources are not; neither is
a caller that resolves anywhere else; and nothing changes until the node
knows its public address. The rule is the pure function `source_check`.

The trade-off: with the rule on, any host on your own LAN can claim to be any
node registered at your public address. If you do not trust every device on
your LAN, set `allow_same_nat = false` and give your other node a static
table entry with its LAN address instead.

A lookup that is still in progress answers `Pending`; the core then emits
`Event::AuthPending` and the platform finishes the decision with
`Node::resolve_auth` once the answer is in (the host does this
automatically).

**Stricter than ASL3.** ASL3 3.10.9 with a static node table accepted a link
whose source IP did not match the table, and its shipped dialplan accepts any
link from 127.0.0.1 (see `reference/asl3/FINDINGS.md`, "Source-IP check").
Asterism rejects both. Set `enforce_source_ip = false` for ASL3's behaviour.

Accepted links are transceive node legs. They may not run DTMF commands.

## lookup-asl-dns: node records

AllStarLink publishes each registered node under `nodes.allstarlink.org`:

```text
123456.nodes.allstarlink.org.            300 IN TXT "NN=123456" "IP=203.0.113.7" "PT=4569"
123456.nodes.allstarlink.org.            300 IN A   203.0.113.7
_iax._udp.123456.nodes.allstarlink.org.  300 IN SRV 10 10 4569 123456.nodes.allstarlink.org.
```

(observed 2026-11-30; node number and address replaced by examples). The TXT
record carries the node number, IPv4 address and IAX2 port; a node with no
record answers NOERROR with no data. The crate parses the TXT record
(`parse_txt`, `parse_dig_answer`) and keeps answers in `DnsCache` with their
TTL (clamped to 30 s to 1 h; "no such node" is remembered 60 s, a failed
query 10 s). It does no I/O: the platform sends the query.

`asterism-host` with `lookup = "dns"` runs `dig +noall +answer TXT` on a
helper thread (falling back to the system resolver's A record and port 4569
if `dig` is not installed), so the UDP loop never waits for DNS. The static
`[nodes]` table is always consulted first, as ASL3 consults its `[nodes]`
stanza first.

## statpost: status reports

ASL3's app_rpt reports each node's status to the AllStarLink stats service
when `statpost_url` is set in rpt.conf; this crate does the same for
Asterism, off unless the owner turns it on (the `statpost` setting, see
[Configuration](configuration.md#status-reports-statpost)).

What it builds was taken from app_rpt's source (`statpost()`,
`do_link_post()` and `do_key_post()` in `apps/app_rpt.c`, `__mklinklist()`
in `apps/app_rpt/rpt_link.c`, `statpost_time` in `rpt_config.c`; app_rpt
3.10.9 and 3.11.0, github.com/AllStarLink/app_rpt) and checked against ASL3
posting to a local receiver in the reference VM
([capture](../conformance/captures/asl3/README.md)). The crate's tests
replay that capture's timeline and must produce every report byte for byte
(`tests/asl3_capture.rs`).

| Part | What it does |
|---|---|
| `Statpost` | The schedule: a *link report* at start, every interval (default 60 s, clamped to 30 to 600 s as app_rpt clamps `statpost_time`) and 200 ms after a link is added or comes up; a *key report* after the local receiver keys or unkeys. Builds each report's URL with `seqno`, `time`, `nodes` (newest link first, as app_rpt's list), uptime and `keytime` |
| `Activity` | The totals from the core's events: keyups and transmit time (audio going out through the bridge, a radioless hub's "transmitter"), commands run, transmit timeouts. `totalkerchunks` is always 0, as app_rpt never counts it |
| `links()` | The node's links from a core status snapshot: node legs as `T` or `R`, outbound links still connecting as `C`; IAX clients are not links |
| `check_url`, `parse_interval` | The `statpost_url` and `statpost_interval` rules, shared by `provision`, the web UI and the firmware |
| `parse_http_date`, `WallClock` | A wall clock from HTTP `Date` headers, for boards that have no other |

The board runs it on a `statpost` thread (core 0, low priority, stack in
PSRAM) that reads the node thread's once-a-second snapshot and totals,
reports only while registered (as ASL3 does from app_rpt 3.11.0), and takes
its time from the registration server's `Date` header. It has not been run
on a board against a receiver yet.

## The core's own lookup and link features

`asterism-core` ships `StaticLookup` (a node table) and uses whatever
`NodeLookup` the platform gives `Node::set_lookup` for DTMF link commands.

| DTMF | Command |
|---|---|
| `*1<node>` | Disconnect a link |
| `*2<node>` | Link monitor-only (we receive its audio, send none) |
| `*3<node>` | Link transceive |
| `*70` | Status: `Event::Status` with one line of text, and an announcement (below) |
| `*76` | Disconnect all node links |

A node number ends after 6 digits, or after a 1.5 s pause once it has at
least 4; `#` or a 3 s pause cancels. Only legs allowed to command run them:
by default MD5-authenticated clients yes, everything else no;
`may_command` per `[[client]]` in `asterism-host`. DTMF is never forwarded
to other legs. `*2`/`*3` on an existing link changes its mode.

## asterism-host settings for links

| Key | Default | Meaning |
|---|---|---|
| `auth` | `"none"` | Add `"asl-node"` to accept inbound node links |
| `lookup` | `"static"` | `"dns"` adds AllStarLink DNS after `[nodes]` |
| `dns_domain` | `nodes.allstarlink.org` | Zone for `lookup = "dns"` |
| `[nodes]` | empty | `<node> = "host:port"` (port defaults to 4569) |
| `[asl_node] enforce_source_ip` | `true` | Reject links whose source IP is not the node's |
| `[asl_node] allow_same_nat` | `true` | Accept a LAN source for a node whose address is `public_ip` (same NAT) |
| `[asl_node] public_ip` | unset | This node's public address as the registration server would see it (the host does not register); the same-NAT rule needs it |
| `[asl_node] allow` | unset | Only these node numbers may link in |
| `[asl_node] deny` | `[]` | These may never link in |
| `[[client]] may_command` | `true` | The client may run DTMF commands |

See `crates/asterism-platform-host/example.toml`.
