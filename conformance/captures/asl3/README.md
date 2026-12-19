# ASL3 reference captures

Captures of the ASL3 reference peer (`reference/asl3`, private nodes
1996 to 1999 only), made with `reference/asl3/capture <scenario>`. Each
`.markers.txt` lists the steps with the VM's clock; `.summary.txt` is the
decoded IAX2 traffic. See [reference/asl3/README.md](../../../reference/asl3/README.md)
and [docs/conformance.md](../../../docs/conformance.md#captures).

## asl3-statpost-1998: statpost (issue #21)

What ASL3's app_rpt sends to the AllStarLink stats service when
`statpost_url` is set, received by a local fake receiver instead.

- `asl3-statpost-1998.requests.json`: every request, one JSON object per
  line in a JSON array: the receiver's time (`t`, Unix seconds), the
  client's address (`peer`), `method`, `target` (path and query exactly as
  sent), `version`, `headers` (in order, names as sent) and `body`.
- `asl3-statpost-1998.markers.txt`: the steps.

### How it was made

`reference/asl3/capture statpost` (2026-12-19, ASL3 package `asl3`
3.19.0, Asterisk 22.10.1+asl3-3.10.9, so app_rpt 3.10.9, on the arm64 VM):

1. On the Mac, `conformance/asterism_conformance/statpost_receiver.py`
   listens on `127.0.0.1:4680` (`ASL3_STATPOST_PORT`). QEMU's user-mode
   network makes it `10.0.2.2:4680` inside the VM; the VM's firewall lets
   out nothing but 10.0.2.2, so nothing could reach the real service.
2. In the VM, node 1998's stanza gets `statpost_url =
   http://10.0.2.2:4680/uhandler` (runtime only, in
   `custom/rpt/asl3ref.conf`, marked `;asl3ref-statpost`). Before Asterisk
   restarts, the VM checks that every active `statpost_url` in its
   configuration points at `http://10.0.2.2:<port>/`, and stops otherwise.
   `statpost_time` is left at ASL3's default (60 s). Asterisk restarts, so
   the uptime and `seqno` start over.
3. Steps (see the markers): 130 s idle; `rpt fun 1998 *31999` (link to 1999,
   transceive); `rpt playback 1998 rpt/goodafternoon`; `*11999`; `*21999`
   (monitor only); `*31997` (a link to the DUT address, where nothing
   listens, so it stays connecting); `*11997` and `*11999`; 70 s idle.
4. The line is removed and Asterisk restarts again; `reference/asl3/up`
   also starts from the packaged files.

The VM's nodes never register (provisioning comments out every
`register =>` line). app_rpt 3.10.9 posts anyway; from 3.11.0 it posts
only for a registered node (below).

Nothing secret is in it: statpost carries no password or key (the node
number, links and totals are public on the stats pages). The VM's node
numbers are private test numbers.

### What it shows

Nine reports, all `GET`, `HTTP/1.1`, no body, headers `Host:
10.0.2.2:4680`, `User-Agent: asterisk-libcurl-agent/1.0`, `Accept: */*`:

| seqno | when (s after the restart) | why | `nodes` |
|---|---|---|---|
| 1 | 0 | start | (empty) |
| 2, 3 | 60, 120 | interval | (empty) |
| 4 | 132 | link to 1999 answered (0.8 s after the command) | `T1999` |
| 5 | 192 | interval (from report 4) | `T1999` |
| 6 | 216 | monitor link answered; the unlink at 207 s brought none | `R1999` |
| 7 | 276 | interval | `R1999` |
| 8 | 282 | new link to 1997, connecting | `C1997,R1999` (newest first) |
| 9 | 342 | interval; both links gone | (empty) |

Each is

```text
/uhandler?node=1998&time=<unix>&seqno=<n>&nodes=<links>&apprptvers=3.10.9&apprptuptime=<s>&totalkerchunks=0&totalkeyups=<n>&totaltxtime=<s>&timeouts=0&totalexecdcommands=<n>&keyed=0&keytime=<s>
```

The fields, from app_rpt's source (github.com/AllStarLink/app_rpt, tags
3.10.9 and 3.11.0; `apps/app_rpt.c` `statpost()`, `do_link_post()`,
`do_key_post()`, `update_timers()`; `apps/app_rpt/rpt_link.c`
`__mklinklist()` and `__kickshort()`; `apps/app_rpt/rpt_config.c`
`statpost_time`; `configs/rpt/rpt.conf`):

| Field | Meaning |
|---|---|
| `node` | The node number (`myrpt->name`) |
| `time` | Unix time, seconds (`time()`, unsigned) |
| `seqno` | Reports from this node since Asterisk started, from 1 (`++statpost_seqno`) |
| `nodes` | The node's own links, newest first (app_rpt's link list inserts at the front), each a mode letter and the node name: `T` transceive, `R` monitor, `L` local monitor, `C` not yet connected; names starting with `0` (not real links) are skipped. Only adjacent links, not theirs |
| `apprptvers` | app_rpt's version |
| `apprptuptime` | Seconds since app_rpt started (`now - starttime`) |
| `totalkerchunks` | Declared but never counted in app_rpt: always 0 |
| `totalkeyups` | Times the transmitter keyed (`log_keyed()`; a radioless hub "transmits" link audio, telemetry and playback) |
| `totaltxtime` | Seconds transmitting (`totaltxtime / 1000`) |
| `timeouts` | Transmit timeouts (time-out timer) |
| `totalexecdcommands` | Functions run (DTMF and `rpt fun`: 1 after `*31999`, 3 after `*11999` and `*21999`) |
| `keyed` | The local receiver is keyed (COR); 0 on these radioless nodes |
| `keytime` | Seconds since the receiver last keyed or unkeyed; before the first keyup, since 10 s (`RPT_LOCKOUT_SECS`) before the node started, so `apprptuptime + 10` here |

When app_rpt posts:

- a *link report* (all of the above) when its timer runs out: at start
  (the timer starts at 0), then every `statpost_time` seconds (default 60,
  clamped to 30 to 600) after the last link report;
- 200 ms after a link is added or answered (`__kickshort` sets the timer to
  `LINKPOSTSHORTTIME`, 200 ms, if it is longer); a link going away does not;
- a *key report*, `...&seqno=<n>&keyed=<0|1>&keytime=<s>` only, when the
  local receiver keys or unkeys (`rpt_keyed`, `keypost`). Not in this
  capture: the VM's nodes have no receiver to key. Asterism's crate builds
  it from the source alone (unit-tested), and only the host's simulated
  radio produces one.

The request is a plain libcurl GET of the URL, with app_rpt's User-Agent;
the reply's body is ignored and a status outside 2xx is logged once per
run of failures. Each report runs on its own thread, so a slow server does
not hold up the node.

Since app_rpt 3.11.0 (`perform_statpost()`), a report is sent only when the
node is registered (`RPT_REGISTRY()` from HTTP registration, else
`IAXREGISTRY()`), and over the address family it registered with. The
report is still built and its `seqno` used. 3.10.9, the version captured,
has no such check.

Not taken from the capture or the source: forum reports that the stats
service accepts a report only from the node's registered address (so it may
fail behind carrier-grade NAT). The project never posts to the real
service, so that stays unverified.
