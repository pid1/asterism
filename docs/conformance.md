# Conformance

`conformance/` is a Python harness (pytest, standard library only at run
time) that checks a node against RFC 5456 and observed ASL3 behaviour. It
has a scripted IAX2 peer and runs the scenarios in the catalog below.
Details of the peer and every RFC ambiguity are in
[conformance/README.md](../conformance/README.md).

## Ways to run it

| What | How | Needs |
|---|---|---|
| Self-tests | `conformance` | Nothing. Every DUT scenario skips |
| Scenarios against a running DUT | `ASTERISM_DUT=127.0.0.1:4571 ASTERISM_DUT_USER=... ASTERISM_DUT_SECRET=... ASTERISM_DUT_NODE=1997 conformance scenarios` | Any IAX2 node you started (TOK-02, CLI-01, AUTH-00, HAR-CALL-01, AUD-01; with `ASTERISM_BR03=1` also the ten-minute BR-03) |
| Link scenarios with a managed DUT | `ASTERISM_HOST_BIN=$PWD/target/debug/asterism-host ASTERISM_ASL3=127.0.0.1:4569 conformance scenarios/test_links.py scenarios/test_announce.py` | A built `asterism-host`; the ASL3 VM for the scenarios marked VM below |
| Registration scenarios | `ASTERISM_HOST_BIN=$PWD/target/debug/asterism-host conformance scenarios/test_registration.py` | A built `asterism-host` (the registration mock starts itself; no VM) |
| Statpost scenarios | `conformance-suite statpost` (or `ASTERISM_HOST_BIN=... ASTERISM_ASL3=127.0.0.1:4569 conformance scenarios/test_statpost.py`) | A built `asterism-host` (the receiver and the registration mock start themselves); the ASL3 VM for STP-02 only |
| Client-account scenarios with a managed DUT | `conformance-suite clients` (or `ASTERISM_HOST_BIN=... conformance scenarios/test_clients.py`) | A built `asterism-host`; no VM (CLI-03, AUTH-01) |
| Radio scenarios with a simulated radio port | `conformance-suite radio` (or `ASTERISM_HOST_BIN=... conformance scenarios/test_radio.py`) | A built `asterism-host`; no VM, no radio (TOT-01, ID-01, DTM-01) |
| Audio quality | `conformance-suite audio`, or against a board: `visqol-setup` once, then `ASTERISM_DUT=... ASTERISM_VISQOL_PYTHON=$PWD/target/visqol-venv/bin/python conformance scenarios/test_audio_quality.py` with the variables of the second row | A built `asterism-host`, or a board with a client account; no VM. About 2.5 minutes ([AUD-01](#aud-01-audio-quality)) |
| Every DUT scenario, as CI runs it | `conformance-suite` | The ASL3 VM running (`reference/asl3/up`) |

Managed-DUT scenarios start their own `asterism-host` as node 1997 on UDP
4570 (`ASTERISM_DUT_PORT`), with `--control` (commands on stdin) and
`--pcap` (every datagram it sends and receives), and stop it afterwards.
The ASL3 reference peer runs as described in
[reference/asl3/README.md](../reference/asl3/README.md): start it with
`reference/asl3/up`. Scenarios that need it skip when `ASTERISM_ASL3` is
unset or the VM does not answer over SSH. They only ever use the VM's
private nodes 1998 and 1999.

`conformance-suite` (`conformance/run-dut-suite`) builds `asterism-host` and
runs them all: `test_links.py` against the VM and scripted peers,
`test_registration.py` against the registration mock (REG-01, REG-02, on
`ASL3_DUT_PORT` + 3), then `test_statpost.py` against a local statpost
receiver and the registration mock (STP-01 and STP-03 on `ASL3_DUT_PORT` + 5
to + 7, STP-02 linked with the VM on `ASL3_DUT_PORT`), then `test_scenarios.py` against an `asterism-host`
with an MD5 client (TOK-02, CLI-01, HAR-CALL-01) and against one with
`auth = "none"` (TOK-02, AUTH-00), then `test_clients.py` with its own
`asterism-host`s holding several client accounts (CLI-03, AUTH-01, on
`ASL3_DUT_PORT` + 4), then `test_webui.py` against an `asterism-host`
with the web UI on (WEB-01 to WEB-04), then `test_radio.py` against
`asterism-host`s with a simulated radio port (TOT-01, ID-01, DTM-01, on
`ASL3_DUT_PORT` + 10 and up; see [below](#radio-scenarios)), and last
`test_audio_quality.py` (AUD-01, on `ASL3_DUT_PORT` + 30). Give mode
names (`links`, `registration`, `statpost`, `md5`, `none`, `clients`, `webui`,
`radio`, `audio`) to run only those; all but `links` and `statpost` run without the VM. Unlike a plain
`conformance` run, a scenario that skips fails it, except AUTH-00 in the MD5
run and CLI-01 and HAR-CALL-01 in the `auth = "none"` run. Reports, traces and
pcaps go to `conformance/reports/suite/<links|registration|statpost|md5|none|clients|webui|radio|audio>/` (or
`$SUITE_REPORTS`). It reads the VM's ports from `ASL3_IAX_PORT` and
`ASL3_DUT_PORT`, so it works with a second VM on other ports.

### In CI

The `links (ASL3 reference peer)` job, defined in `.github/workflows/links.yml`
and called by the `links` job in `.github/workflows/tests.yml`, runs
`conformance-suite` on every pull request and push to `main`: it enables KVM
on the `ubuntu-latest` runner, boots and provisions the VM (Debian amd64
under KVM, see [reference/asl3/README.md](../reference/asl3/README.md#hosts-and-accelerators)),
builds `asterism-host` and fails on any failing or unexpectedly skipped
scenario. Each run uploads `conformance/reports/suite/` (one JSON report per
mode, `<mode>/conformance-report.json`, every trace and pcap, and the DUTs' own pcaps) as the artifact
`conformance-links-<attempt>`; they hold only private test identities (and
example node 123456 for the registration scenarios, whose fake password
never reaches the reports: see below). When
the job fails it also uploads `reference/asl3/status` and the tail of the
VM's Asterisk log. Only the verified Debian base image is cached between runs,
keyed by its published SHA-512; ASL3 is installed from its apt repository on
every run.

### Isolation between scenarios

Every scenario that uses the VM starts with nodes 1998 and 1999 unlinked and
idle: the `asl3` fixture drops their links, then polls `rpt show variables`
until `RPT_TXKEYED`, `RPT_RXKEYED` and `RPT_NUMLINKS` are 0 on both for 3 s
in a row (up to 240 s; the wait is recorded as `asl3_idle_wait_s` in the
report). This is what keeps BR-01 deterministic in suite order (issue #6;
see the last items below).

## Scenario catalog

Every scenario ID used in the harness, the code and the captures is listed
here. "VM" marks scenarios that need the ASL3 reference peer. Status is
*implemented* (a pytest scenario exists in `conformance/scenarios/`) or
*planned* (not written yet).

| ID | Scenario | Pass criteria | VM | Status |
|---|---|---|---|---|
| TOK-01 | Outbound NEW gets a CALLTOKEN and is re-sent with the token | The DUT's first NEW carries an empty CALLTOKEN IE; after CALLTOKEN (from source call 0 or 1) it re-sends NEW with exactly that token, the same source call number, oseqno 0 and otherwise the same IEs; the link comes up addressing the peer's real call number. A late duplicate CALLTOKEN (before ACCEPT, or on the established link) does not break the link. Against scripted peers and against ASL3 1998 | yes (one of its variants) | Implemented |
| TOK-02 | Inbound NEW without a token | An empty CALLTOKEN IE gets one CALLTOKEN and nothing else, so no call state is allocated; tokenless and bad-token NEWs never progress | | Implemented |
| TOK-03 | Duplicate CALLTOKEN after a stall | The DUT's CALLTOKEN reaches the client after its retransmission timer, so the empty NEW is re-sent and both CALLTOKENs arrive back to back; the DUT answers both and the call still completes (the client ignores a CALLTOKEN's source call number) | | Implemented |
| AUTH-00 | A build with no auth plugin receives NEWs from a node and a client | Both are rejected after the token check (a board: build with `--features no-auth`; passed on a Nanit, 2026-12-12) | | Implemented |
| AUTH-01 | Repeated wrong secrets from one address | Five wrong secrets are REJECTed; the next attempt, even with the right secret, gets no reply at all (blocked for 60 s) | | Implemented |
| CLI-01 | IAX client connects with MD5 | Accepted with the right secret, REJECTed with a wrong one | | Implemented |
| CLI-03 | Several client accounts; one revoked | CLI-01 passes for each of three accounts and each leg gets its own account's `may_command`; an unknown username is challenged and REJECTed; after a restart without one account, that client is REJECTed with its old secret and the other two still connect | | Implemented |
| CLI-02 | Client sends `*3<node>` as DTMF | The DUT links to ASL3; a client without `may_command` cannot; DTMF is not forwarded | yes | Implemented |
| LNK-01 | DUT connects to ASL3 transceive (`*3`) | Link up within 3 s; `rpt nodes 1998` lists T1997 | yes | Implemented |
| LNK-02 | ASL3 connects to the DUT | Accepted; `asl-node` accepts it with the source-IP check on | yes | Implemented |
| LNK-03 | Source-IP mismatch | A `radio` NEW whose node resolves to another IP is REJECTed (and an unknown node); a matching one is accepted | | Implemented |
| LNK-06 | Same-NAT source rule | A `radio` NEW from a LAN address claiming a node whose lookup address is the DUT's own public address (`public_ip`) is accepted; from loopback, for a node elsewhere, with `allow_same_nat` off or without `public_ip` it is REJECTed (skips on a machine with no private IPv4 address) | | Implemented |
| LNK-04 | Monitor-only link (`*2`) | No DUT audio reaches ASL3; ASL3 audio reaches a client on the DUT | yes | Implemented |
| LNK-05 | Disconnect from either side | `!!DISCONNECT!!`, HANGUP 400 ms later, ACKed; both sides' link lists update | yes | Implemented |
| TXT-01 | Link list and keyed TEXT messages | The DUT's link text matches the commanding side of the ASL3 capture; ASL3's telemetry and link list are parsed | yes | Implemented |
| ANN-01 | A client sends `*70` (announcements on, no phrase bank) | The client receives the announcement as audio (tones and CW); the status event is still emitted; a second client on the DUT receives no audio (audience `local`) | | Implemented |
| ANN-02 | A node links in to a DUT with a client, then hangs up | The client hears the link come up and go down; the linked node receives no announcement audio but still gets its link-list TEXT (audience `local`); with audience `all` the node hears it too | | Implemented |
| COD-01 | ASL3 limited to ADPCM (iax.conf in the VM only, restored afterwards) links to the DUT, then the DUT to it | Both calls use format 0x20 (80-byte payloads); the DUT's own NEW still names μ-law as FORMAT, with CAPABILITY μ-law + ADPCM (+ GSM); a 1 kHz tone played on 1998 reaches a μ-law client on the DUT as 1 kHz (over 80 % of its energy), and the client's tone reaches ASL3 as 1 kHz ADPCM (decoded from the DUT's pcap) | yes | Implemented |
| COD-02 | ASL3 limited to GSM (iax.conf in the VM only, restored afterwards) links to the DUT, then the DUT to it | As COD-01 with format 0x2 (33-byte payloads): the DUT's own NEW names μ-law as FORMAT, with CAPABILITY μ-law + ADPCM + GSM; a 1 kHz tone each way (the client's tone decoded from the DUT's pcap with the harness's bit-exact GSM decoder, `iax2.GsmDecoder`) | yes | Implemented |
| BR-01 | Three legs: a client and ASL3 nodes 1998 and 1999 | Each leg hears the other two and not itself | yes | Implemented |
| BR-02 | Ninth leg when the cap is 8 | REJECTed cleanly after authentication (cause 34) | | Implemented |
| BR-03 | Load: every leg talking at once for 10 minutes (`scenarios/test_load.py`, run with `ASTERISM_BR03=1`; `ASTERISM_BR03_LEGS`, `ASTERISM_BR03_SECONDS`) | Every leg stays up, receives at least 99 % of its frames with no gap over 100 ms, PINGs are answered and HANGUPs acknowledged; the DUT's tick timing is read from its log. On a Nanit over Wi-Fi (2026-12-12): 5 talkers run 10 minutes (one 160 ms gap); 7 saturated its Wi-Fi (#103). On an E290 (2026-12-18), after Wi-Fi's hot paths moved back to IRAM and its buffers rose to 16: 8 talkers pass, 10 minutes | | Implemented |
| REL-01 | 5 % random loss and up to 50 ms jitter on full frames | Retransmits succeed with no desync: 60 PING/LAGRQ exchanges all answered, nothing left unacknowledged | | Implemented |
| REL-02 | Timestamp wrap on mini frames | Wrap at 65 536 ms in both directions with no audio gap over 40 ms (about 70 s) | | Implemented |
| REG-01 | HTTP registration succeeds and refreshes | Request body matches the registration contract; the next registration comes `refresh` seconds later (16 s, then a `refresh` of 2 raised to the 15 s minimum), against the local registration mock, never the public service | | Implemented |
| REG-02 | Registration server down, timing out, answering 5xx or malformed | Retries back off: 5 s then 10 s with the board's timing; with shortened timing the delay doubles to its cap for each failure mode and the host keeps to it; a client call stays up and answers PINGs throughout; after recovery the backoff resets | | Implemented |
| STP-01 | Statpost from an idle node, on the simulated clock, to the local receiver while registered with the mock | Reports at start and every 60 s, each the same request ASL3 sent in the same state (`asl3-statpost-1998`, reports 1 to 3: method, path, parameter and header names in order, every value but `node`, `time`, `seqno` and `apprptvers`); none early; a link still connecting is reported 200 ms later as `C<node>` (ASL3's report 8) | | Implemented |
| STP-02 | Statpost while linked with ASL3's node 1998 | Each link is reported within 2.5 s of coming up as `T1998`, then (after an unlink and a monitor-only link) `R1998`, with the commands run counted as ASL3 counted them (ASL3's reports 4 and 6); an unlink brings no early report: the next, with no links, comes at the 30 s interval | yes | Implemented |
| STP-03 | Statpost off, and on but unregistered | Nothing is sent in 10 simulated minutes with no `[statpost]`, nor with `[statpost]` and no registration (the log says why); the receiver itself records a request (positive control) | | Implemented |
| DTM-01 | DTMF over a link and from RF audio | All 16 digits decoded from IAX2 DTMF (a client, both framings, and a node link; never forwarded) and from the simulated radio's receive audio (three levels, twists and timings); none falsely detected in the speech corpus, which is still a substitute: synthetic speech (raw and through ADPCM) and codec output rebuilt from the ASL3 capture vectors and checked against ASL3's hashes. RF digits run no command unless `rf_commands` is on | | Implemented (simulated radio; speech corpus substitute) |
| TOT-01 | Time-out timer | With bridge audio held for 250 s, PTT drops at 180 s ± 0.5 s (0.0 s off on the simulated clock), stays down while the audio goes on, rearms when it stops and sends the timeout tone; the next audio keys again; PTT off from the start; a 60 s setting drops at 60 s | | Implemented (simulated radio) |
| ID-01 | CW ID cadence | Over 25 minutes of overs: an ID within 600 s of every moment of transmit activity and one after the last over (polite, over-traffic and idle IDs all seen), none on an idle channel after that; the ID decodes as the callsign at 20 WPM, 800 Hz, below the voice level; no transmission at all without a callsign | | Implemented (simulated radio) |
| AUD-01 | Audio quality through the node | Speech and a tone from one client to another: clean, with 40 ms of jitter, with 3 % loss, and to an ADPCM and a GSM listener. MOS-LQO at least 4.4, 4.2, 4.0, 3.1 and 4.0; speech altered at most 1 %, 3 % and 6 % (μ-law cases), at most 4 frames dropped or inserted when clean; median delay at most 250 ms; tone SNR at least 35 dB and THD at most −40 dB. [Details](#aud-01-audio-quality) | | Implemented |
| WEB-01 | Web UI on a managed `asterism-host` (`[webui]`): status page open, admin pages behind login | Status 200 with the default-password warning; settings redirect to login; gzipped assets; a public DNS name in `Host` refused | | Implemented |
| WEB-02 | Web UI login, CSRF and secrets | Login refused without its CSRF token and with a wrong password; a settings POST refused without the session's CSRF token or from another Origin; a saved secret shows only as Set and never appears in a response or the export | | Implemented |
| WEB-03 | Web UI default-password gate | The firmware page refuses updates while the password is the default; after a change the gate opens and the old password no longer logs in | | Implemented |
| WEB-04 | Link control over the web UI with `nodectl`, between two managed hosts | Refused without a password, with a wrong one and with the default one; then listen-only, two-way, unlink and unlink all take effect and the far node sees the link; an unknown node and a bad setting are refused with the reason; no secret on a command line, in output or sent to a public address | | Implemented |
| FUZZ-01 | Frame parser fuzzing, time-boxed | No panics | | Implemented: `parse_frame`, `parse_ies`, `dns_wire`, `portmap_wire` and `mesh_wire` run 3 minutes each on every pull request and 30 minutes weekly (`.github/workflows/fuzz.yml`, `fuzz` command); a crash fails the job and uploads the reproducer. See [Development](development.md#fuzzing) |
| HAR-CALL-01 | Harness smoke test: client call | Connect, 2 s tone, PING/LAGRQ answered, clean HANGUP (skips with `ASTERISM_DUT_AUTH=none` or no credentials) | | Implemented |

LNK-02, LNK-03, LNK-05 and the same-NAT rule have also been run by hand
against the E290 with the ASL3 VM pointed at it (`ASL3_DUT_ADDR`); the
procedure and results are in
[Heltec E290](platforms/heltec-e290.md#manual-check-an-asl3-node-linking-in).

TOK-02, CLI-01, AUTH-00, HAR-CALL-01, BR-03 (`scenarios/test_load.py`, only when
asked for) and AUD-01 (`scenarios/test_audio_quality.py`) run against any DUT you
started (`ASTERISM_DUT`); AUD-01 starts its own without one. The other implemented scenarios are in
`scenarios/test_links.py`, `scenarios/test_announce.py`,
`scenarios/test_registration.py`, `scenarios/test_clients.py`,
`scenarios/test_statpost.py`, `scenarios/test_webui.py` and
`scenarios/test_radio.py` and start their
own `asterism-host`. Managed DUTs run with announcements off (the
harness writes `[announce] enabled = false`) because link and bridge
scenarios count the audio each leg receives; the ANN scenarios and TXT-01
turn them on, so TXT-01 also shows the link TEXT is unchanged with an
announcer installed. CLI-03 and AUTH-01 exercise the `iaxclient` plugin and
the core on the host; the board builds its client accounts into the same
plugin from NVS (`crates/asterism-device-config`, unit-tested), but neither
scenario has been run against a board yet.

## Radio scenarios

TOT-01, ID-01 and DTM-01 (`scenarios/test_radio.py`) need no radio: the
managed `asterism-host` gets a `[radio]` section, which puts a simulated
radio port on its bridge. The port logic is `asterism-radio`, the crate a
board will use ([Radio](radio.md)); only the port is simulated. It records
every PTT edge with the node's time and the transmitted audio, and takes
receive audio from files the harness writes (`radio rx-file`). Bridge
audio for the radio to transmit comes from the host's test leg (`talk
<ms>`, a 1 kHz tone at −16 dBFS). TOT-01, ID-01 and the RF part of DTM-01
start the host with `--sim-clock`: its clock moves only on the control
command `advance <ms>`, 20 ms per tick, so ID-01's 35 simulated minutes
take a few seconds and the timings are exact (TOT-01 measures 180.0 s).
The link part of DTM-01 runs in real time against scripted peers. The DUTs
use the placeholder callsign N0CALL.

DTM-01's speech part uses a substitute corpus, not yet the recorded speech
AUD-01 added: synthetic voiced speech
(every harmonic of a gliding pitch through gliding formants, with noisy
consonants), the same through ADPCM, and codec output rebuilt from the
ASL3 capture vectors (1 000 random GSM frames decoded, random ADPCM codes
decoded, the 1 kHz test tone through ADPCM), each checked bit for bit
against the FNV-1a hashes ASL3 recorded
(`captures/asl3/asl3-*-1998-1999.vectors.txt`).

None of this has run on a board: no board has a radio yet ([#33](https://github.com/pid1/asterism/issues/33)),
and the hardware runner ([#29](https://github.com/pid1/asterism/issues/29))
will repeat the scenarios on one.

## AUD-01: audio quality

`scenarios/test_audio_quality.py` connects two clients to the DUT. One plays
the speech in `conformance/corpus/` (four sentences, four speakers, from CMU
ARCTIC, whose terms allow redistribution) or a 1004 Hz tone; what the other
receives has been through the talker's jitter buffer, the mixer and the
listener's codec. It is scored two ways, because neither is enough alone:

- **Dropouts**, by finding where in the sent audio each 10 ms of the received
  audio came from: speech that matches nothing (concealed, faded or changed)
  and whole frames dropped or inserted. The jitter buffer moves in 20 ms
  steps, so one or two of these while it settles are normal.
- **Distortion and noise**, with [ViSQOL](https://github.com/google/visqol)
  in speech mode (MOS-LQO, 1 to 5), and SNR and THD on the tone. ViSQOL hardly
  notices dropouts: with 10 % of the frames silenced it still gave 4.25.

The delay is from sending a sample to receiving the packet that carries it,
so it includes the network both ways but not the 20 ms a talker needs to fill
a frame, nor the listener's own buffer.

ViSQOL (Apache-2.0) comes from the Python port `visqol-python`, checked by its
authors against Google's C++ version. `visqol-setup` installs it with
hash-pinned packages in a separate environment under `target/`, so the harness
itself still needs only the standard library. Its scores are for comparing
runs with each other: untouched 8 kHz speech gets 4.7, not 5, and it rates
ADPCM (3.49 for the codec alone) below GSM, although ADPCM carries more than
twice the data. PESQ was not used because of its licence terms.

To change the pinned packages, edit `conformance/visqol/requirements.in` and,
in that directory, run `uv pip compile requirements.in --python-version 3.13
--universal --generate-hashes --no-emit-package libsvm-official -o
requirements.txt`. libsvm is left out: it has no ready-built package for
Linux, and ViSQOL uses it only in audio mode, not for speech.

Measured 2026-12-21:

| Case | `asterism-host`, 2 runs | E290 over Wi-Fi, 3 runs |
|---|---|---|
| Clean: MOS-LQO | 4.73 | 4.73 to 4.74 |
| Clean: speech altered; frames dropped or inserted | 10 ms of 9.9 s; 1 | 10 ms of 9.9 s; 1 |
| Clean: median delay | 53 to 62 ms | 55 to 64 ms |
| 40 ms of jitter: MOS-LQO; median delay | 4.74; 71 to 73 ms | 4.58 to 4.74; 79 to 110 ms |
| 3 % loss: MOS-LQO; speech altered | 4.50; 270 ms | 4.50 to 4.57; 270 to 290 ms |
| ADPCM listener: MOS-LQO | 3.45 to 3.49 | 3.45 to 3.49 |
| GSM listener: MOS-LQO | 4.46 | 4.44 to 4.46 |
| Tone: SNR, THD (the same as the tone sent) | 39.4 dB, −63.7 dB | 39.4 dB, −63.7 dB |

The delay limit was meant for Ethernet hardware; there is no Ethernet board
yet ([#26](https://github.com/pid1/asterism/issues/26)), so it was measured
over Wi-Fi. What a board's own speaker sounds like is not measured here.

## Registration mock

REG-01 and REG-02 never contact the AllStarLink registration service.
`asterism_conformance/regmock.py` is a local mock of it on 127.0.0.1 that
follows the contract observed on the wire (registration is in no RFC):

- request: `POST`, `Content-Type: application/json`, body
  `{"port": <IAX2 UDP port>, "data": {"nodes": {"<node>": {"node": "<node>", "passwd": "<password>", "remote": 0}}}}`;
- reply: JSON with `ipaddr` (the address the server saw), `port`,
  `refresh` (seconds until the next registration) and `data`.

It checks every request against that contract and can be switched at any
time to answer 503, a non-JSON body, JSON without `ipaddr`, nothing at all
(timeout), or to stop listening (server down).

The host is pointed at it with a host-only configuration section,
`[registration_mock]` (see [configuration](configuration.md#registration-mock-host-only-tests)).
It accepts only `http://` to a loopback IP address and port, refuses to
start without `insecure_plain_http = true`, and logs a warning at start. The
host has no other registration path. Firmware registers only with
`https://register.allstarlink.org/` over HTTPS with ESP-IDF's CA bundle and
has no override: the mock section lives in `asterism-platform-host`, which
firmware does not link, and `crates/asterism-plugin-reg-asl-http/tests/firmware_endpoint.rs`
(run by `tests`) fails if a firmware source posts registrations to anything
but `REGISTER_URL`, contains an `http://` URL or a mock setting, depends on
the host crate, or stops attaching the CA bundle.

The scenarios use example node 123456 and an obviously fake password. The
mock compares the password itself and records only whether it matched; its
records show `passwd` as `<redacted>`. The DUT's configuration, the only
file that holds the password, is written to a private temporary directory
(not the report directory CI uploads) and removed when the DUT stops. Each
scenario checks the password is absent from the host's log, control output
and pcap, the mock's records and the report details, with a positive
control that it is present in the configuration the host was given.

Every scenario writes a row to `reports/conformance-report.json` with a JSON
trace and pcap of the harness side; managed-DUT scenarios add the DUT's own
pcap (`details.dut_pcaps`).

## Statpost receiver

STP-01 to STP-03 never contact the AllStarLink stats service.
`asterism_conformance/statpost_receiver.py` is a local HTTP receiver on
127.0.0.1 that records each request exactly as it arrived (request line,
headers in order, body) and answers 200. The same receiver recorded ASL3's
own reports (`reference/asl3/capture statpost`, with the VM reaching it as
10.0.2.2), so the scenarios compare Asterism's reports with ASL3's request
for request. Statpost is not in any RFC: the harness's knowledge of it
comes from that capture and app_rpt's source, the same exception to the
clean-room rule as the registration mock.

The host is pointed at it with `[statpost]` (see
[configuration](configuration.md#statpost-to-a-local-receiver-host-only-tests)),
which accepts only `http://` to a loopback address. As on the board, the
host reports only while registered, so the scenarios run the registration
mock too (example node numbers, the same obviously fake password).

Values that legitimately differ from ASL3's: `node`, `time`, `seqno`,
`apprptvers` (Asterism's version) and the `User-Agent` header; uptime,
`keytime` and the totals are compared with ASL3's when the state is the
same (STP-01) and otherwise checked for what they must be.

## Captures

| Folder | What |
|---|---|
| `conformance/captures/asl3/` | ASL3 talking to itself and to clients: the ground truth for app_rpt behaviour. `asl3-statpost-1998.*` is node 1998's statpost reports to a local receiver ([README](../conformance/captures/asl3/README.md)); `asl3-adpcm-1998-1999.*` is ASL3 limited to ADPCM, with known-answer vectors from its own codec (`.vectors.txt`; see reference/asl3/FINDINGS.md, "ADPCM"); `asl3-gsm-1998-1999.*` the same for GSM, plus a check that the payloads on the wire equal its codec's output ("GSM") |
| `conformance/captures/asterism-dut/` | Asterism (node 1997) linked with ASL3 1998/1999: outbound transceive link, idle cadence, audio, telemetry, disconnect from either side, inbound link, monitor link |

`asterism-dut/asl3-ignores-calltoken-src0.pcap` (VM side, before the fix):
ASL3 1998 calls the DUT, the DUT answers each NEW with a CALLTOKEN from
source call 0, and ASL3 ignores it and retransmits the NEW at +2, +12 and
+22 s.

Only the summaries and markers are in the repository; the packet files are
not. `asterism-dut/dut-1997-asl3.pcap` was captured inside the VM (`tcpdump -i
enp0s1 udp port 4570`); `.dut-side.pcap` is the same session from
`asterism-host --pcap`; `.summary.txt` is `reference/asl3/capture summarize`
of the VM capture with the step markers. Use `tshark -d udp.port==4570,iax2`
for the DUT-side file.

## Call-token behaviour checked by TOK-01

- The DUT ignores the source call number of a CALLTOKEN, from 0 (the
  call-token document) and from 1 (ASL3) alike, and learns the peer's call
  number from its first real frame.
- A second CALLTOKEN that arrives after the DUT re-sent NEW but before
  ACCEPT (what a retransmitted empty NEW produces) makes it re-send NEW once
  more with the newer token, from the same source call number; the scripted
  server treats that as a retransmission of the call it already has and the
  link comes up.
- A CALLTOKEN on an established link matches no call (its source call
  number is the stateless one), so the DUT answers it with one stateless
  INVAL to that number and otherwise ignores it; the link stays up.

## Behaviour found while linking with ASL3

- ASL3 (as a caller) ignores a CALLTOKEN reply whose source call number is 0,
  the value Digium's "IAX2 Security" document requires, and keeps re-sending
  its NEW without a token. ASL3 itself sends source call 1, and so does
  Asterism now.
- ASL3 accepted Asterism's NEW without CODEC_PREFS, LANGUAGE, CALLINGPRES/TON/
  TNS, IE 57, ADSICPE or DATETIME.
- ASL3 lists a link Asterism opened as monitor as `T1997`: the mode is not
  signalled.
- `rpt fun` commands run asynchronously in app_rpt; a `*1` for a link that is
  not up can still be queued when the next link comes up and then drop it.
  The fixtures therefore only unlink links that `rpt nodes` lists.
- ASL3 hub nodes (duplex 2, `Local/pseudo`) speak a link announcement on
  their own transmitter for every link change a node makes or sees ("node 1
  9 9 8 connected to node 1 9 9 7", "remote disconnected", each about 10 to
  14 s with the courtesy tone), and stream digital silence to every link
  while keyed. Announcements are queued and played one after another, and
  the transmitter stays keyed between them. The link scenarios change links
  every few seconds, so in a full `test_links.py` run without isolation the
  queue grew to minutes: the VM's verbose log showed announcements for
  scenarios that had already finished still playing more than 100 s into
  BR-01, node 1998's `rpt stats` showed a time-out (180 s time-out timer)
  after a single suite run on a freshly provisioned VM, and BR-01's
  `rpt playback` waited behind the queue, so a leg heard nothing in its
  window. This was earlier read as the hub being "stuck keyed"; it is the
  queue. Asterism sent no audio meanwhile. Waiting for both nodes to be idle
  before each scenario (above) removes it; BR-01 now waits at most 60 s for
  its own legs to be quiet (3.2 s in practice) instead of 200 s.
- If the DUT disappears without `!!DISCONNECT!!`, ASL3 keeps the link in
  state `C` (connecting) and reconnects when the DUT next links in.
