# Asterism conformance harness

A scripted IAX2 peer and a pytest scenario suite for checking an IAX2 node (Asterism, ASL3 or any
other implementation) against RFC 5456 and AllStarLink behaviour. It produces a machine-readable
JSON report plus a JSON-lines frame trace and a pcap for every scenario.

Python 3.12 or later (3.15 in the devenv), standard library only at runtime; pytest and pytest-asyncio for tests. BSD-3-Clause.

**Clean room.** Written from RFC 5456, the IANA IAX parameters registry and Digium's public
"IAX2 Security" document only. No code from Asterisk (chan_iax2), Ampersand/&-ASL, Wireshark or any
IAX2 library was read, and nothing in `crates/` was read: the harness is an independent reading of
the RFC, so it can catch the Rust implementation's misreadings. One exception: HTTP registration is
in no RFC, so the registration mock (`regmock.py`) follows the contract recorded in
[docs/conformance.md](../docs/conformance.md#registration-mock), which comes from the registration
plugin's documentation and the observed service, not from an independent reading. Likewise
statpost (STP-01 to STP-03): its receiver (`statpost_receiver.py`) only records requests, and the
scenarios compare Asterism's reports with ASL3's own, captured with that receiver
([docs/conformance.md](../docs/conformance.md#statpost-receiver)). The GSM decoder is a port of the
one in `crates/asterism-plugin-codec-gsm`, checked against libgsm's own output.

## Layout

| Path | What it is |
|---|---|
| `asterism_conformance/iax2.py` | Wire format: full/mini/meta frames, IEs, constants, μ-law (G.711), MD5 response, tone generation and detection |
| `asterism_conformance/peer.py` | `ScriptedPeer`: asyncio UDP peer with full-frame reliability; CLIENT and SERVER roles; the CLI |
| `asterism_conformance/trace.py` | JSON-lines trace and a pcap writer (synthetic Ethernet/IPv4/UDP headers) |
| `asterism_conformance/pytest_plugin.py` | `scenario` marker, per-scenario trace fixture, JSON report |
| `asterism_conformance/dut.py` | Drivers for a managed `asterism-host` DUT (`--control`, `--pcap`) and the ASL3 VM (`reference/asl3/ssh`) |
| `asterism_conformance/regmock.py` | A local mock of the AllStarLink registration service (REG-01, REG-02): contract check, redacted records, failure modes |
| `asterism_conformance/statpost_receiver.py` | A local fake receiver for statpost reports (STP-01 to STP-03, and `reference/asl3/capture statpost`): records each request exactly, 127.0.0.1 only |
| `tests/selftest/` | Peer-vs-peer tests on 127.0.0.1 (client role against server role) and codec unit tests |
| `scenarios/` | Scenarios against a device under test (DUT); `test_links.py`, `test_registration.py` and the others but `test_scenarios.py` manage their own `asterism-host`; `test_radio.py` gives it a simulated radio port and clock (TOT-01, ID-01, DTM-01) |
| `captures/asl3/`, `captures/asterism-dut/` | ASL3 reference captures, and Asterism linked with ASL3 |

## Running

Inside the repo's devenv: `conformance` (runs `python -m pytest` here).

Without devenv, with Nix:

```bash
cd conformance
nix shell --impure --expr 'let pkgs = (builtins.getFlake "nixpkgs").legacyPackages.${builtins.currentSystem};
  in pkgs.python315.withPackages (p: [p.pytest p.pytest-asyncio])' -c python -m pytest
```

(`nix shell nixpkgs#python315 nixpkgs#python315Packages.pytest ...` does not work here: the pytest
in that shell does not see pytest-asyncio.)

With no `ASTERISM_DUT` set, the self-tests run and every DUT scenario is skipped.

### Against a device under test

```bash
ASTERISM_DUT=127.0.0.1:4569 \
ASTERISM_DUT_USER=demo-client ASTERISM_DUT_SECRET=... \
python -m pytest scenarios
```

| Variable | Meaning |
|---|---|
| `ASTERISM_DUT` | `host:port` of the DUT. Unset: scenarios skip |
| `ASTERISM_DUT_USER`, `ASTERISM_DUT_SECRET` | An MD5 IAX client account on the DUT (CLI-01 skips without them) |
| `ASTERISM_DUT_NODE` | Node number to dial (default `123456`) |
| `ASTERISM_DUT_AUTH` | Set to `none` when the DUT was built without an auth plugin (AUTH-00 skips otherwise) |
| `ASTERISM_BIND` | Local address to bind (default `0.0.0.0`) |
| `ASTERISM_REPORT` | Report path (or `--conformance-report`); default `reports/conformance-report.json` |
| `ASTERISM_HOST_BIN` | `asterism-host` binary for the managed-DUT scenarios: every file but `test_scenarios.py` and `test_load.py` (they skip when unset) |
| `ASTERISM_DUT_PORT` | UDP port of the managed DUT (default 4570, where the ASL3 VM expects node 1997) |
| `ASTERISM_ASL3` | `host:port` of the ASL3 reference peer, e.g. `127.0.0.1:4569`; scenarios that need it skip when unset or not running |
| `ASTERISM_ASL3_SSH` | The VM's ssh wrapper (default `reference/asl3/ssh`) |

Managed-DUT scenarios start `asterism-host` as node 1997 with a generated config, drive it over
stdin (`connect 1998`, `status`, ...), read its own pcap, and drive ASL3 with
`rpt fun|playback|nodes` on the VM's private nodes 1998 and 1999 only:

```bash
cargo build -p asterism-platform-host
reference/asl3/up      # for the scenarios that need ASL3
ASTERISM_HOST_BIN=$PWD/target/debug/asterism-host ASTERISM_ASL3=127.0.0.1:4569 \
  conformance scenarios/test_links.py
```

`conformance-suite` (`run-dut-suite`) does all of this in one go, as CI does: it builds
`asterism-host`, runs every scenario file but `test_load.py` (BR-03, ten minutes, only on request), with
`test_scenarios.py` against both an MD5 and an `auth = "none"` asterism-host, and fails on any
unexpected skip. See
[docs/conformance.md](../docs/conformance.md#ways-to-run-it).

Only point the harness at the ASL3 reference peer, your own node or the scripted server. Never at a
public node.

### Report

`reports/conformance-report.json` has one row per scenario:

```json
{"scenario": "TOK-02", "test": "scenarios/test_scenarios.py::test_TOK_02_...", "result": "pass",
 "duration_s": 3.01, "trace": "reports/traces/TOK-02-....jsonl", "pcap": "reports/traces/TOK-02-....pcap",
 "details": {"calltoken_src_call": 1, "...": "..."}, "message": null}
```

`result` is `pass`, `fail`, `skip` or `error`. `details` holds what the scenario observed. Traces
and pcaps sit next to the report in `traces/`. Wireshark dissects IAX2 on UDP 4569 automatically.
For other ports use *Decode As… → UDP port → IAX2*, or `tshark -d udp.port==N,iax2`.

## CLI (manual poking)

```bash
python -m asterism_conformance.peer server --port 4570 [--user u --secret s] \
    [--auth md5|open|none] [--media echo|tone|silence|none] [--tone 1000] \
    [--answer ringing_answer|answer_ringing|answer|none] [--record-dir DIR] \
    [--no-calltoken] [--trace t.jsonl] [--pcap t.pcap] [--duration S]

python -m asterism_conformance.peer client --target host:port --user u --secret s \
    --number 123456 --tone 1000 --seconds 5 [--dtmf '*3' --dtmf-mode rfc|begin_end] \
    [--record rx.wav] [--trace t.jsonl] [--pcap t.pcap] [--no-calltoken]
```

The server prints one line per finished call (user, number, how it ended, voice frames received,
DTMF digits). The client exits 0 when the call was accepted, answered and hung up cleanly.

## Python API

```python
from asterism_conformance.peer import ScriptedPeer, CallOptions, ServerConfig

async with ScriptedPeer(name="client") as peer:
    call, res = await peer.call(("127.0.0.1", 4570),
                                CallOptions(username="demo-client", secret="...", called_number="123456"))
    assert res.accepted and await call.wait_answered()
    await call.send_tone(1000, 2.0)          # full VOICE frame, then mini frames every 20 ms
    await call.send_dtmf("*3", mode="rfc")   # or mode="begin_end"
    rtt = await call.ping(); lag = await call.lagrq()
    await call.hangup()
    call.write_wav("rx.wav")
```

Misbehaviour knobs on `CallOptions`: `token_mode` (`normal`, `omit`, `empty_only`, `override` with
`token_override`), a wrong `secret`, `initial_ts_ms` (starts the call clock near the 16-bit wrap),
`full_voice_interval`, `dtmf_begin_frametype`, `extra_ies`. `ScriptedPeer.fetch_token()` gets a
token without continuing, so it can be replayed stale or from another socket (wrong source).
`ScriptedPeer(drop_hook=..., loss=0.1, seed=1)` simulates loss in either direction, and
`delay_hook=lambda direction, data, frame: seconds` delays individual datagrams (jitter, reordering). `send_raw()`
sends arbitrary bytes.

Server role (`ScriptedPeer(server=ServerConfig(...))`): requires call tokens (stateless HMAC
tokens bound to source IP and port, 10 s lifetime), MD5 auth for named users (`auth="md5"`),
`auth="open"` or `auth="none"` (reject everything after the token check, like a build with no
auth plugin), RINGING/ANSWER in either order, echo or tone, WAV recording per call, honours
HANGUP, answers unknown-call frames with INVAL.

## What is implemented

| Area | Status |
|---|---|
| Full/mini frame encode/decode, IEs, C-bit subclasses | Implemented. Meta frames are detected and counted, not decoded |
| Reliability: oseqno/iseqno, ACK, retransmit with R bit and exponential backoff, retry limit → teardown, VNAK both ways, duplicate re-ACK, INVAL after hangup | Implemented |
| Call tokens (client and server), MD5 AUTHREQ/AUTHREP | Implemented |
| RINGING/ANSWER either order, PING/PONG, LAGRQ/LAGRP, POKE (stateless PONG), TEXT, QUELCH/UNQUELCH, UNSUPPORT for unknown IAX subclasses | Implemented |
| μ-law voice: full VOICE frame first and at timestamp wrap, mini frames every 20 ms, 16-bit wrap reconstruction, WAV recording, tone detection (Goertzel) | Implemented |
| DTMF: single RFC DTMF frame, or DTMF_BEGIN (0x0C) / DTMF_END (0x01) | Implemented; the values match an ASL3 capture |
| JSON-lines trace, pcap | Implemented. The pcap was checked with tshark (IAX2 dissected, 0 malformed) |
| HTTP registration: a local mock of the service (`regmock.py`), never the real one | Implemented (REG-01, REG-02) |
| ADPCM (format 0x20) encode and decode, bit-exact with ASL3 (`iax2.AdpcmState`), for decoding a DUT's pcap (COD-01) and a call's audio (AUD-01) | Implemented; the scripted peer can call as an ADPCM listener, but answers in μ-law only |
| GSM 06.10 (format 0x2) decode, bit-exact with ASL3's libgsm (`iax2.GsmDecoder`, ported from `crates/asterism-plugin-codec-gsm`, libgsm's notice kept), for decoding a DUT's pcap (COD-02) and a call's audio (AUD-01) | Implemented; decode only; the scripted peer can call as a GSM listener, but answers in μ-law only |
| IPv6, trunking (meta trunk frames), encryption, RSA, IAX2 REGREQ registration, transfers, sending or answering in codecs other than μ-law | Planned / not implemented |

### Scenarios

The full catalog (every ID, its pass criteria and status) is in
[docs/conformance.md](../docs/conformance.md#scenario-catalog). How each is implemented here:

| ID | Status |
|---|---|
| TOK-02 | Implemented: empty-IE NEW gets one CALLTOKEN and nothing else for 3 s; tokenless NEW and invalid-token NEW never reach AUTHREQ/ACCEPT |
| TOK-03 | Implemented (`test_links.py`, managed `asterism-host`): both CALLTOKENs of a retransmitted empty NEW held until they arrive together; the call must still be accepted |
| CLI-01 | Implemented: MD5 challenge offered, right secret accepted, wrong secret REJECTed |
| AUTH-00 | Implemented: with `ASTERISM_DUT_AUTH=none`, a client NEW and a node-style NEW (`radio`) both complete the token exchange and are then REJECTed |
| HAR-CALL-01 | Implemented. Harness-local smoke test: connect, 2 s 1 kHz tone, up 5 s without remote hangup, PING and LAGRQ answered, HANGUP ACKed, received audio saved as WAV |
| HAR-CALL-01 skips | With `ASTERISM_DUT_AUTH=none` or without client credentials |
| LNK-01, LNK-02, LNK-04, LNK-05, TXT-01, CLI-02, BR-01 | Implemented (`test_links.py`): managed `asterism-host` plus the ASL3 VM |
| LNK-03, LNK-06, BR-02, REL-01, REL-02 | Implemented (`test_links.py`): managed `asterism-host` plus scripted peers (LNK-06 skips on a machine with no private IPv4 address) |
| TOK-01 | Implemented (`test_links.py`): the DUT links to a scripted node that answers CALLTOKEN from source call 0 or 1, with no duplicate, a late duplicate CALLTOKEN before ACCEPT, or one on the established link; asserted from the DUT's own pcap. Also against ASL3 1998 (VM) |
| REG-01, REG-02 | Implemented (`test_registration.py`): managed `asterism-host` as node 123456 with `[registration_mock]` pointed at `regmock.py`; REG-02 holds a client call up and PINGs it throughout |
| CLI-03, AUTH-01 | Implemented (`test_clients.py`): managed `asterism-host` with three made-up client accounts; CLI-01's checks for each (shared in `asterism_conformance/checks.py`), revocation by restart, and the failed-login block |
| ANN-01, ANN-02 | Implemented (`test_announce.py`): managed `asterism-host` with announcements on, plus the ASL3 VM or scripted peers |
| COD-01, COD-02 | Implemented (`test_links.py`): ASL3 limited to one codec; the DUT's own pcap decoded and compared |
| STP-01 to STP-03 | Implemented (`test_statpost.py`): reports to `statpost_receiver.py`, compared with ASL3's captured ones |
| WEB-01 to WEB-04 | Implemented (`test_webui.py`): managed `asterism-host` with the web UI on |
| TOT-01, ID-01, DTM-01 | Implemented (`test_radio.py`): a simulated radio on a simulated clock |
| BR-03 | Implemented (`test_load.py`): every leg talking for ten minutes against a DUT you started; only with `ASTERISM_BR03=1` |
| AUD-01 | Implemented (`test_audio_quality.py`): speech and a tone from one client to another through the DUT; dropouts by comparing sent and received audio (`asterism_conformance/audio.py`), MOS-LQO with ViSQOL (`visqol/`, its own environment), delay, SNR and THD |

The self-tests also run TOK-02, CLI-01, AUTH-00 and HAR-CALL-01 against the scripted server as a
stand-in DUT, in both `md5` and `none` auth modes, and check that the others skip cleanly. That
checks the scenarios themselves, not any real implementation.

## RFC ambiguities and the choices made

These are the points where RFC 5456 (or the call-token document) can be read more than one way.
Items marked **ASL3** were observed against the local ASL3 reference peer on 2026-11-30.

1. **Subclass C bit.** No rule says when to use the power-of-two form. Values below 0x80 are sent
   plain (μ-law = 0x04), the C bit is used only for larger powers of two, and both forms are decoded.
2. **MD5 RESULT encoding.** "MD5 digest of the challenge string and the password string", carried
   as UTF-8. We send `md5(challenge + secret)` as 32 lowercase hex characters and compare
   case-insensitively. **ASL3** sent a 9-digit decimal challenge.
3. **CODEC PREFS** is "Required" in the NEW table (6.2.2) but MAY in 8.6.35, and its encoding is
   unspecified. We omit it; 8.6.35 says negotiation then uses CAPABILITY and FORMAT.
4. **CALLINGTNS** is two octets (8.6.31). We send `0x0000`. CALLINGPRES and CALLINGTON are sent as 0.
5. **ACK for NEW/AUTHREP.** 6.9.1 says NEW and AUTHREP MUST be ACKed even though a response
   follows. The server sends an ACK and then the response. **ASL3** does the same.
6. **ACK timestamp.** ACK "MUST return the same time-stamp it received". **ASL3** ACKed our NEW
   (timestamp 0) with timestamp 6. So ACKs are matched by iseqno first; the timestamp is only a
   secondary match.
7. **VNAK range.** "retransmit all frames with a higher sequence number than the VNAK message's
   iseqno". Because iseqno is the next expected number, we retransmit seq ≥ iseqno.
8. **Retransmissions** set the R bit, keep the original timestamp and oseqno, and refresh iseqno
   (the RFC is silent on iseqno).
9. **Timers.** RTO starts at 2 × RTT from the last PING/PONG (7.2.1). Before any RTT the initial
   RTO is 0.5 s. RTO is floored at 0.1 s, backs off ×2 to the 10 s ceiling, and the call is torn down
   without further interaction after 4 retries (section 7 default).
10. **Full voice frame cadence.** 6.10 says a full frame MUST be sent when the timestamp is a
    multiple of 32768; 8.1.2 says SHOULD at the 16-bit wrap (65536). Default: at the wrap
    (`full_voice_interval=0x10000`). Set 0x8000 for the other reading. The receiver copes with
    either, and with none: it reconstructs the 32-bit timestamp from mini frames with a half-window
    rule.
11. **"Timestamps MUST be in order … ignore and VNAK".** Applied literally, this would discard
    legitimate retransmissions. Ordering and duplicate detection use oseqno; a backwards
    timestamp is recorded as an anomaly, not dropped. Our own full frames use strictly increasing
    timestamps, except frames that echo one (ACK, PONG, LAGRP).
12. **HANGUP.** "Destroy the call" conflicts with HANGUP being reliable. The leg goes to `closing`,
    retransmits HANGUP until ACKed or out of retries, then is destroyed. Destroyed legs answer
    later frames with INVAL (re-ACKing a retransmitted HANGUP) for a 5 s linger.
13. **DTMF subclass** is "the actual DTMF digit": we use the digit's ASCII code. **DTMF begin/end**
    is not in RFC 5456 or the IANA registry (0x0C–0xFF unassigned). The ASL3 capture
    `captures/asl3/asl3-client-md5-1998.pcap` (frames 1679 and 1691) shows a client sending frame type
    **0x0C** (begin) and then frame type **0x01** (end) for the same digit, about 100 ms apart, with
    the subclass set to the ASCII code (`*` = 0x2a). Mode `begin_end` does exactly that; mode
    `rfc` sends only the 0x01 frame. The same capture shows ASL3 sending CONTROL subclass 0x0b
    (Option) with a short payload; the harness ACKs it and otherwise ignores it.
14. **DATETIME** gives seconds 5 bits (0–31). We never send it; it is decoded as raw fields.
15. **OSPTOKEN** is 0x34 in RFC 5456 but 0x35 per RFC Errata 2871 and the IANA registry
    (0x34 = VARIABLE). We follow IANA.
16. **VERSION first.** The server flags a NEW whose first IE is not VERSION as an anomaly but does
    not reject it.

Call tokens (not in the RFC):

17. **Re-sent NEW.** After CALLTOKEN the client "MUST send its initial request again". We keep the
    source call number, reset oseqno/iseqno to 0 and restart the call clock (timestamp 0).
    **ASL3** accepted this as a server. As a client, ASL3 keeps the clock running instead (first NEW
    timestamp 17, re-sent NEW 18, in `captures/asl3/asl3-client-md5-1998.pcap`). A server must
    accept both.
18. **Header of stateless replies.** The document says CALLTOKEN "MUST be sent with a source call
    number of 0" and gives no timestamp or sequence values. Our server sends source 0, echoes the
    NEW timestamp, and sets oseqno 0 and iseqno = NEW.oseqno + 1. **ASL3** sends **source call 1**,
    timestamp 0, oseqno 0, iseqno 1, with a 51-byte token `<epoch>?<40 hex>` (timestamp plus SHA1,
    as the document's section 4.1 describes). TOK-02 therefore records the source call number but
    does not fail on it; the client ignores it, as the document requires. **ASL3 as a caller**
    does *not* ignore it: it silently drops a CALLTOKEN from source call 0 and keeps re-sending its
    NEW (seen linking ASL3 to Asterism, 2026-11-30), so Asterism sends source call 1 too.
19. **NEW with no CALLTOKEN IE.** TOK-02's catalog wording ("we send CALLTOKEN") differs from the
    document's example 3.3.2 (REJECT without allocating a call number). TOK-02 sends both kinds:
    an empty IE must get CALLTOKEN; no IE may get REJECT or silence, but never AUTHREQ/ACCEPT.
    **ASL3**: REJECT from source call 1 with no IEs at all. Our server: REJECT from source 0
    with CAUSE "CALLTOKEN support required".
20. **Invalid token.** The document says "drop it and not respond". **ASL3** answered a malformed
    token with a REJECT (source call 1, no IEs). TOK-02 accepts either. Our server drops.
21. **Unknown user with MD5.** Our server challenges anyway and rejects after AUTHREP, so usernames
    cannot be enumerated. **ASL3**, given a made-up username and secret, sent AUTHREQ (MD5) and
    then REJECT ("No authority found", CAUSECODE 50) about 1 s after AUTHREP. That delay is the brute-force delay RFC 6.9.1
    allows; CLI-01 waits up to 10 s.
22. **CALLTOKEN's source call number.** The call-token document says 0 and that the client must
    ignore it; **ASL3** and Asterism send 1. The client learns the remote call number from the
    call's first real frame and never from a CALLTOKEN: a duplicate CALLTOKEN (the answer to a
    retransmitted empty NEW) can arrive just after the NEW with the token has gone out, and taking
    its number sent the AUTHREP to call 1 (issue #58; scenario TOK-03). The scripted server sends
    0 by default; `ServerConfig.stateless_src_call = 1` imitates ASL3.
22. A server without token support may answer the empty-IE NEW directly with AUTHREQ/ACCEPT
    (document example 3.3.3); the client accepts that.

## Unverified

- TOK-02 passes against the local ASL3 reference peer (`reference/asl3`, 2026-11-30).
- The `test_links.py` scenarios run against `asterism-host` and the ASL3 VM on every pull request
  (CI job `links (ASL3 reference peer)`, via `conformance-suite`; see docs/conformance.md).
- CLI-01, AUTH-00 and HAR-CALL-01 pass against `asterism-host` (2026-11-30); they have not been
  run against ASL3.
- IPv6 is not supported (targets are resolved to IPv4).

## Sources

- RFC 5456, *IAX: Inter-Asterisk eXchange Version 2*, <https://www.rfc-editor.org/rfc/rfc5456.txt>
- IANA, *Inter-Asterisk eXchange (IAX) Parameters*, <https://www.iana.org/assignments/iax-parameters>
  (CALLTOKEN IAX subclass 0x28, CALLTOKEN IE 0x36, RFC Errata 2871)
- Digium, *IAX2 Security*, document version 1.0, 2009-09-03,
  <https://downloads.asterisk.org/pub/security/IAX2-security.pdf> (section 3.2 call token
  validation, 3.3 example exchanges, 4.1 Asterisk's token payload)
- Asterisk documentation, *IAX2 Security*,
  <https://docs.asterisk.org/Configuration/Channel-Drivers/Inter-Asterisk-eXchange-protocol-version-2-IAX2/IAX2-Security/>
- RFC 1321 (MD5 test vector used in the unit tests), ITU-T G.711 (μ-law)

## License

BSD 3-Clause, see [LICENSE](LICENSE).
