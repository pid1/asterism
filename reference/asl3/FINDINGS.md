# ASL3 reference peer: observed protocol facts

All facts observed 2026-11-30 in conformance/captures/asl3/ (frame numbers = tshark frame numbers in the named pcap; each pcap has .summary.txt with every IE of every signalling frame and .markers.txt with step times) or read from the config files the asl3 packages install (package `asl3-asterisk-config`, files in `/etc/asterisk`; copied locally to `.cache/shipped-config/` by `up`, not redistributed here). File and line references below are to those files as installed by asl3-asterisk-config for ASL3 3.10.9. Nothing here comes from Asterisk/app_rpt source.

| Capture | Scenario |
|---|---|
| asl3-link-1998-1999.pcap | 1998 *3 1999 (transceive), 70 s idle, audio each way, sendtext/sendall, disconnect by initiator; then 1999 *2 1998 (monitor), audio each way, disconnect by NON-initiator |
| asl3-client-md5-1998.pcap | Asterisk chan_iax2 as IAX client (asterism-test, MD5) -> 1998 while 1998 linked to 1999; DTMF *99, audio, #, hangup |
| asl3-pyclient-md5-1998.pcap | conformance peer.py client from the Mac (seen as 10.0.2.2): good secret, then wrong secret |
| asl3-srcip-check.pcap (+ .asterisk-log.txt) | user `radio` calls claiming a node number that does / doesn't match the source IP |
| asl3-outbound-to-dut-1997.pcap | 1998 *3 1997 (10.0.2.2:4570), nothing listening |
| asl3-adpcm-1998-1999.pcap (+ .vectors.txt) | iax.conf limited to ADPCM: 1998 *3 1999 with two test signals played on 1998; then an IAX2 call that plays them on the channel itself; then ASL3's codec through `file convert` (2026-12-17, see "ADPCM" below) |
| asl3-gsm-1998-1999.pcap (+ .vectors.txt) | the same with iax.conf limited to GSM; then libgsm and ASL3's `file convert`, and the wire checked against them (2026-12-18, see "GSM" below) |

On lo both legs use 127.0.0.1:4569; distinguish by call numbers.

## Versions

Debian 13.8 arm64, kernel 6.12.118+deb13-arm64; asl3 3.19.0-1.deb13; asl3-menu 1.18-1.deb13; asl3-asterisk(-modules) 2:22.10.1+asl3-3.10.9-1.deb13; app_rpt 3.10.9 (`rpt show version`); dahdi-linux 1:3.4.0-11.asl.deb13 userspace only, no module loaded; shipped modules.conf noloads chan_dahdi (line 51) and res_timing_dahdi (129), loads res_timing_timerfd (130).

## Node link setup (link pcap)

1 NEW (empty CALLTOKEN IE) -> 2 CALLTOKEN (src call 1, oseq 0/iseq 1) -> 3 NEW (same src call 1261, oseq 0, token) -> 4 ACK (callee) -> 5 ACCEPT (FORMAT+FORMAT2 ulaw only) -> 6 ACK -> 7 CONTROL ANSWER(4) -> 8 CONTROL 255 (tshark "stop sounds", not RFC 5456) -> 9,10 ACK.

- No RINGING, no AUTHREQ on node links; ACCEPT->ANSWER < 1 ms. Second link (frames 475-482) identical.
- Transceive (frames 1/3) and monitor (475/477) NEWs carry identical IEs; mode isn't signalled at setup.

NEW IEs in wire order (frame 3; also DUT pcap frame 1): VERSION(11)=2; CALLED NUMBER(1)=target node; CODEC_PREFS(45)="DGC"; CALLING NUMBER(2)=own node; CALLINGPRES(38)=0; CALLINGTON(39)=0; CALLINGTNS(40)=0; IE 57, 4 bytes 0 (unnamed by tshark 4.6.9); LANGUAGE(10)="en"; USERNAME(6)="radio"; FORMAT(9)=0x4 ulaw; FORMAT2(56)=00+u64 0x4; CAPABILITY(8)=0x26 (ulaw,gsm,adpcm); CAPABILITY2(55)=00+u64 0x26; ADSICPE(12)=0x0002; DATETIME(31); CALLTOKEN(54). Absent: CALLING NAME, CALLED CONTEXT, DNID. Dial string from [nodes] `radio@<ip>[:port]/<node>,NONE` (shipped rpt.conf line 43).

Call tokens: every NEW in every capture got CALLTOKEN first (link 1-3, client 1-3, pyclient 1-3 and 3585-3587). Token format `<unix-seconds>?<40 hex>` - treat as opaque. Shipped [radio]/[iaxclient] don't set requirecalltoken; only [iaxrpt] (iax.conf 82) and [allstar-public] (121) set `requirecalltoken = no`; `maxcallnumbers_nonvalidated = 10` (49).

Unreachable DUT: NEW retransmitted (R bit) at +2.0, +12.0, +22.0 s, source port 4569 (DUT pcap frames 1-4).

## Steady state

- Codec ulaw. Voice = 1 full VOICE frame (link 93) then mini frames, 4+160 bytes (UDP len 172) every 20 ms; 3.3 s prompt = 1 full + 166 minis. No voice at all when idle.
- LAGRQ every 10.0 s from each side, answered LAGRP (link 25-29, 31-35...). ASL3 sent LAGRQ to a client 10 s after NEW, just before ANSWER (pyclient 12-13).
- PING every ~21 s each side, PONG reply (link 37-41, 59-62, 81-84, 271-274).
- Unacked full frames retransmitted every 2 s (srcip 718-719).

## TEXT frames (type 7, subclass 0, payload NUL-terminated: link 14 = `4c 20 00`)

- `!NEWKEY1!` first TEXT from each side after ANSWER (link 11, 19, 485, 489).
- `L <list>` = sender's other links, `T`=transceive/`R`=monitor prefix, comma separated, empty = `"L "` (link 14/21/23; client 596 `L T1999` to client, 621 `L TASTTEST-P` to 1999; srcip 1454 `L T1997`). Sent right after connect (caller twice: +45 ms, +280 ms) then every 30 s per side (link 23/51/79/457 and 49/77/455; pyclient 574, 3572).
- Telemetry: `T 1998 COMPLETE` (link 13, 470, 696); `T 1998 CONNECTED,1998,1999` (link 15; client 600 `...,1998,ASTTEST-P`); `T 1998 REMDISC,ASTTEST-P` (client 2844), `T 1998 REMDISC,1997` (srcip 1990). Only the side that ran the command sends telemetry.
- `M 1998 1999 asterism-sendtext-test` (rpt sendtext, link 459); `M 1999 0 asterism-sendall-test` (rpt sendall, link 461).
- `!!DISCONNECT!!` then `T <node> COMPLETE`, HANGUP ~400 ms later, from whichever side disconnects (link 469-473 initiator; 695-699 non-initiator). Other side only ACKs. Link HANGUP has only CAUSECODE(42)=0x00 (473); client hangup CAUSECODE 0x10 (client 2836).
- No `K ...` text observed anywhere.

## Key/unkey

- Key: implicit, voice simply starts; no CONTROL KEY (0x0c) in any capture (link 93/277/501; client 1778).
- Unkey: CONTROL 13 (0x0d, RFC 5456 Unkey Radio), no payload, immediately followed by CNG (type 10, subclass 0, empty) (link 261-262, 445-446, 669-670; client 2200-2201).
- Peers that never send `!NEWKEY1!` (srcip calls) trigger after ~2 s: "newkeytimer expired on connected node, setting newkey from RADIO_KEY_NOT_ALLOWED to RADIO_KEY_ALLOWED" (srcip asterisk-log). CONTROL KEY itself never captured.
- Monitor (*2, 1999 monitors 1998): 1998 sent voice (166 minis from call 2810); 1999's audio sent nothing (0 minis from 12946). `rpt nodes 1999` = `R1998` vs `T1999` for transceive (link markers).
- Client phone mode: `*99` keyed 1998 -> voice to 1999 63 ms after last `9` (client 1769->1778); `#` -> UNKEY+CNG to 1999 52 ms after DTMF END (2190->2200).

## Client calls (client + pyclient pcaps)

NEW/CALLTOKEN/NEW (client NEW adds CALLING NAME, USERNAME asterism-test, CALLING NUMBER 0) -> AUTHREQ (AUTHMETHODS 0x0002 MD5, decimal CHALLENGE, USERNAME) (5) -> AUTHREP MD5 (6) -> ACCEPT ulaw (8) -> RINGING immediately (10) -> ANSWER + CONTROL 255 10.0 s later (18) -> CONTROL 11 OPTION payload `00 01 01` when Rpt() takes the call, ~5.5 s after ANSWER (594) -> `L T1999` (596). All from the called side; timing is the shipped [iax-client] dialplan (extensions.conf 53-70). Empty caller name -> "connection-failed" + hangup.

Wrong secret: REJECT 1.0 s after AUTHREP, CAUSE "No authority found", CAUSECODE 0x32 (pyclient 3589-3592; iax.conf delayreject=yes).

DTMF: Asterisk client sent DTMF_BEGIN(12)/DTMF_END(1) per digit (client 1679/1691); peer.py sent END-only (pyclient 3538-3563); both worked. ASL3 accepted peer.py's minimal NEW (no FORMAT2/CAPABILITY2/CODEC_PREFS, ulaw-only capability).

## Source-IP check

Config: node calls land on [radio] (iax.conf 54, no secret, context radio-secure). [radio-secure] (extensions.conf 14-38): NODENUM=CALLERID(num); hang up if called node not local; if CHANNEL(peerip)=127.0.0.1 connect; else astdb allowlist/<node>/<caller>, denylist/<node>/<caller>; then Rpt(${EXTEN}). [iaxrpt] comment (40-46): Rpt `X` option "disables the normal security checks".

Observed (lookup=file): claim 1997 from 127.0.0.1 -> accepted (srcip 1-17); claim 1997 from 192.0.2.1 (nodes says 10.0.2.2) -> accepted, link up (720-736); claim 1996 from 192.0.2.1 (match) -> accepted (1439-1454). With rpt debug 5: "Resolved by internal: node 1997 to radio@10.0.2.2:4570/1997,NONE", still accepted, no "does not match" warning. So ASL3 3.10.9 with file lookup neither rejects nor warns on mismatch; forum reports show that message is a WARNING (possibly DNS-path only). Scenario LNK-03's "Rejected" is stricter than ASL3.

Side effect: after caller hangup, app_rpt kept the link ~10 s, kept LAGRQ-ing (718-719) and listed it to new links (1454) before REMDISC (1990).

## Packaged config, summarised

Short excerpts and paraphrases of the files `asl3-asterisk-config` installs in `/etc/asterisk` (full files: `.cache/shipped-config/` after `up`).

iax.conf: [general] bindport=4569; disallow=all; allow=ulaw,adpcm,gsm; jitterbuffer=yes; forcejitterbuffer=yes; autokill=yes; delayreject=yes; maxcallnumbers_nonvalidated=10.

[radio] type=user; disallow=all; allow=ulaw,adpcm,gsm; codecpriority=host; context=radio-secure; transfer=no.

[iaxclient](!) type=friend; context=iax-client; auth=md5; host=dynamic; disallow=all; allow=ulaw,adpcm,gsm; transfer=no; #tryinclude custom/iax/iaxclient-users.conf.

extensions.conf [iax-client]: Set NODENUM; ExecIf !RPT_NODE exists ->Hangup; Ringing(); Wait(10); Answer(); CALLSIGN=CALLERID(name); if null -> Playback(connection-failed), Hangup; Playback(rpt/connected-to&rpt/node); SayDigits; Rpt(${EXTEN},P,${CALLSIGN}-P).

rpt.conf: node_lookup_method = dns (default); [nodes] 1999 = radio@127.0.0.1/1999,NONE; [node-main] rxchannel = Local/pseudo ; No radio (hub), duplex=2, hangtime=2000, totime=180000, idtime=540000; functions 1=ilink,1 disconnect, 2=ilink,2 monitor, 3=ilink,3 transceive, 99=cop,6 PTT (phone mode); [1999] rxchannel=SimpleUSB/1999; statpost_url commented (248).

rpt_http_registrations.conf ships an ACTIVE sample `register =>` line pointing at the public registration server (commented out by provisioning).

## ASL3 and a hardware DUT

2026-11-30, the VM with `ASL3_DUT_ADDR` pointing 1997 at an E290 on the LAN
(details in docs/platforms/heltec-e290.md): `rpt fun 1998 *31997` linked in
and the DUT received `!NEWKEY1!`, `T 1998 COMPLETE`, `L ` and `T 1998
CONNECTED,1998,1997` within 60 ms of leg up; after the DUT linked out to 1998,
`rpt nodes 1998` listed the DUT's own links too (`T1997, THWTEST-P`), and a
`*21997` link was listed as `R1997, RHWTEST-P`. Nothing here contradicts the
facts above.

## ADPCM (IAX2 format 0x20)

Observed 2026-12-17 on ASL3 3.19.0 / Asterisk 22.10.1+asl3-3.10.9 (arm64) with
every active `allow = ulaw` and `allow = gsm` in iax.conf commented out
(`reference/asl3/capture adpcm`; the pcap itself is not kept, only its
summary, markers and vectors). Established by treating ASL3 as a black box;
no codec source was read.

- Negotiation: with only ADPCM allowed, ASL3's NEW has FORMAT = CAPABILITY =
  0x20 and the ACCEPT names 0x20. tshark 4.6 labels the format "ADPCM (IMA)";
  it is not IMA (below).
- Framing: one full VOICE frame (subclass 0x20) then mini frames, every 20 ms,
  each payload 80 bytes = 160 samples, two per byte.
- The bytes ASL3 puts on the wire for a known signal played on an IAX2
  channel equal, byte for byte, what its `file convert` writes for that
  signal as a Dialogic `.vox` file (300 frames of the 1 kHz and two-tone
  signals): one codec, `codec_adpcm` (the translator chan_iax2 uses), with
  the `.vox` byte layout on the wire.
- The variant: Dialogic ("OKI") ADPCM, 12-bit, 49 step sizes floor(16 × 1.1^n),
  index adjust -1,-1,-1,-1,+2,+4,+6,+8; input `sample >> 4`, output
  `predictor << 4`; the decoder's half-step term is `(step + 1) >> 1` (rounds
  up; with `step >> 1` a 1 kHz tone drifts thousands of units negative
  within a second); predictor clamped to ±2047; the earlier sample in the
  high nibble; state starts at (0, 0) and is never reset per frame. Encoder
  and decoder written from this reproduce ASL3's output bit for bit on a
  tone, a 32 000-sample test signal (full-scale noise and square, sweep,
  extremes) and 16 000 random bytes (every code, step and the clamp):
  `asl3-adpcm-1998-1999.vectors.txt`,
  `crates/asterism-plugin-codec-adpcm/tests/asl3_vectors.rs`.
- Through app_rpt (1998 -> 1999 link) the tones arrive about 0.73 of their
  level (1 kHz peak 8000 -> 5856; 440 + 1330 Hz 5000 each -> 3548, 3577), as
  any app_rpt playback does; no drift.
- Silence encodes as 0x08 bytes (codes 0 and 8 alternating).

## GSM (IAX2 format 0x2)

Observed 2026-12-18 on ASL3 3.19.0 / Asterisk 22.10.1+asl3-3.10.9 (arm64) with
every active `allow = ulaw` and `allow = adpcm` in iax.conf commented out
(`reference/asl3/capture gsm`; the pcap itself is not kept, only its
summary, markers and vectors).

- The codec: ASL3's `codec_gsm.so` (package asl3-asterisk-modules) links
  `libgsm.so.1`, Debian's libgsm1 1.0.22. `gsm-vectors.py` calls that
  library directly (ctypes, default options) and through `file convert`:
  the outputs are identical on every vector.
- Negotiation: with only GSM allowed, ASL3's NEW has FORMAT = CAPABILITY =
  0x2 and the ACCEPT names 0x2.
- Framing: one full VOICE frame (subclass 0x2) then mini frames, every 20 ms,
  each payload one 33-byte frame starting with the 0xD signature nibble.
- The wire equals the codec: on the IAX2 call that plays the 1 kHz tone on
  the channel, the first 150 payloads equal `file convert` of the tone frame
  for frame (the encoder starts from its reset state at the start of the
  call); the vectors file ends with that check.
- Through app_rpt (1998 -> 1999 link) the 1 kHz tone decodes to 1 kHz (over
  99 % of the energy) at about 0.72 of its level (peak 8000 -> about 5730),
  as for ADPCM. Silence on the link is the frame
  `d820a2e15a5000492492…` (all LARs 0, lag 40, gain 0, every pulse at code 4),
  which is libgsm's encoding of digital silence.

## Statpost (`capture statpost`)

- Plain HTTP `GET <statpost_url>?node=..&time=..&seqno=..<pairs>`, no body,
  headers `Host`, `User-Agent: asterisk-libcurl-agent/1.0`, `Accept: */*`.
  Nothing in the query is encoded (`nodes=C1997,R1999`).
- A link report at start (uptime 0, `keytime` 10), then every 60 s from the
  last link report, and 0.2 to 0.8 s after a link is answered or added
  (connecting: `C`); none when a link goes away.
- Newest link first. `totalkerchunks` is always 0; `totalkeyups` counted a
  TX keyup for the link's telemetry and for playback; `totalexecdcommands`
  counted every `rpt fun`.
- app_rpt 3.10.9 posts for an unregistered node; 3.11.0's source checks
  registration first (not captured). Fields and timing:
  [conformance/captures/asl3/README.md](../../conformance/captures/asl3/README.md).

## Not verified

CONTROL KEY form; DNS-lookup source-IP path; meaning of CODEC_PREFS "DGC" and IE 57; one run showed ANSWER ~500 ms after ACCEPT for the 192.0.2.1 mismatch call (srcip 724-726), not reproduced with debug on.
