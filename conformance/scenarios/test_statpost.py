"""Statpost scenarios (STP-01 to STP-03): a managed asterism-host reporting
its status, as ASL3's statpost does, to a local fake receiver
(asterism_conformance/statpost_receiver.py), compared with what ASL3 itself
sent to the same receiver (captures/asl3/asl3-statpost-1998.requests.json,
made by `reference/asl3/capture statpost`).

Nothing here contacts the AllStarLink stats service: the host's
`[statpost]` accepts only http:// to a loopback address, and it reports
only while registered with the local registration mock (regmock.py).

STP-01 and STP-03 run the host on a simulated clock (no VM); STP-02 links
it with the ASL3 VM's private node 1998 in real time. All of them skip when
ASTERISM_HOST_BIN is unset (see conftest.py).
"""

from __future__ import annotations

import asyncio
import json
import os
import re
import time
from pathlib import Path

import pytest

from asterism_conformance.regmock import RegistrationMock
from asterism_conformance.statpost_receiver import Received, StatpostReceiver

pytestmark = pytest.mark.asyncio

CAPTURE = Path(__file__).resolve().parents[1] / "captures" / "asl3" / "asl3-statpost-1998.requests.json"
FAKE_PASSWORD = "fake-node-password-for-conformance-only"
VERSION = re.compile(r"^\d+\.\d+\.\d+$")


def asl3_reports() -> list[dict]:
    return json.loads(CAPTURE.read_text())


def params(target: str) -> list[tuple[str, str]]:
    """Query parameters in order, split exactly as written (app_rpt encodes
    nothing)."""
    q = target.split("?", 1)[1]
    return [tuple(kv.split("=", 1)) for kv in q.split("&")]  # type: ignore[misc]


def compare(ours: Received, theirs: dict, *, node: str, host_header: str, same: dict[str, str] | None = None,
            ) -> dict:
    """Checks one of our reports against one of ASL3's for the same state.

    Must be identical: method, HTTP version, path, no body, the parameter
    names and their order, the header names and their order, `Accept`, and
    every value but those that legitimately differ: `node` (ours), `time`
    (the clock), `seqno` and `apprptvers` (Asterism's own version, digits and
    dots as app_rpt's), `nodes` (other node numbers) and the values in
    ``same`` (given here instead). Returns the differences allowed, for the
    report."""
    assert ours.method == theirs["method"] == "GET"
    assert ours.version == theirs["version"]
    assert ours.body == b"" and theirs["body"] == ""
    assert ours.path == theirs["target"].split("?")[0], (ours.target, theirs["target"])
    a, b = params(ours.target), params(theirs["target"])
    assert [k for k, _ in a] == [k for k, _ in b], f"parameters differ:\n ours  {ours.target}\n ASL3  {theirs['target']}"
    mine, asl3 = dict(a), dict(b)
    assert mine["node"] == node
    assert abs(int(mine["time"]) - ours.t) <= 5, "time is not the Unix time"
    if "apprptvers" in mine:
        assert VERSION.match(mine["apprptvers"]), mine["apprptvers"]
    want = {**asl3, **(same or {})}
    for k in mine:
        if k in ("node", "time", "seqno", "apprptvers") or (k == "nodes" and "nodes" not in (same or {})):
            continue
        assert mine[k] == want[k], f"{k}={mine[k]}, want {want[k]} (ours {ours.target})"
    assert [h for h, _ in ours.headers] == [h for h, _ in theirs["headers"]], (ours.headers, theirs["headers"])
    assert ours.header("Host") == host_header
    assert ours.header("Accept") == dict(theirs["headers"])["Accept"]
    return {"ours": ours.target, "asl3": theirs["target"], "user_agent": ours.header("User-Agent"),
            "asl3_user_agent": dict(theirs["headers"])["User-Agent"]}


def dut_port(offset: int) -> int:
    return int(os.environ.get("ASTERISM_DUT_PORT", "4570")) + offset


async def wait_reports(rx: StatpostReceiver, n: int, timeout: float) -> list[Received]:
    deadline = time.monotonic() + timeout
    while len(rx.received()) < n and time.monotonic() < deadline:
        await asyncio.sleep(0.05)
    return rx.received()


async def wait_registered(dut, timeout: float = 10) -> None:
    st = await dut.wait_status(lambda s: s.get("registration", {}).get("state") == "registered", timeout)
    assert st.get("registration", {}).get("state") == "registered", f"not registered: {st.get('registration')}"


def start(make_dut, node: str, port: int, rx: StatpostReceiver | None, mock: RegistrationMock | None,
          interval: int = 60, **kw):
    cfg = dict(node=node, port=port, **kw)
    if rx is not None:
        cfg["statpost"] = {"url": rx.url, "interval_secs": interval}
    if mock is not None:
        cfg["registration_mock"] = {"url": mock.url, "password": FAKE_PASSWORD}
    return make_dut(**cfg)


# ---------------------------------------------------------------------------
# STP-01
# ---------------------------------------------------------------------------


@pytest.mark.scenario("STP-01")
async def test_STP_01_idle_reports_match_asl3(make_dut, details):
    """An idle node reports at start and then every 60 s (ASL3's default),
    each report the same request ASL3 sent in the same state (seconds 0, 60
    and 120 after the start: no links, totals 0, keytime 10 s more than the
    uptime); a link still connecting is reported within 200 ms, in front,
    as `C<node>`, as ASL3 did."""
    asl3 = asl3_reports()
    port = dut_port(5)
    with StatpostReceiver() as rx, RegistrationMock(password=FAKE_PASSWORD, node="1997", port=port) as mock:
        dut = start(make_dut, "1997", port, rx, mock, sim_clock=True,
                    nodes={"1996": "127.0.0.1:9"})  # nothing answers there: stays connecting
        await wait_registered(dut)
        host = f"127.0.0.1:{rx.port}"
        got = []
        await dut.advance(20)
        got = await wait_reports(rx, 1, 5)
        assert len(got) == 1, "no report at start"
        idle = {"nodes": ""}
        compared = [compare(got[0], asl3[0], node="1997", host_header=host, same=idle)]
        for i in (1, 2):
            await dut.advance(59_000)
            await asyncio.sleep(0.5)
            assert len(rx.received()) == i, "a report before the interval was up"
            await dut.advance(1_000)
            got = await wait_reports(rx, i + 1, 5)
            assert len(got) == i + 1, f"no report {i + 1} after 60 s"
            compared.append(compare(got[i], asl3[i], node="1997", host_header=host, same=idle))
        # A link that never comes up.
        await dut.request("connect 1996 transceive", r"^(ok|error) \*31996")
        await dut.advance(300)
        got = await wait_reports(rx, 4, 5)
        assert len(got) == 4, "no report after the new link"
        p = dict(params(got[3].target))
        assert p["nodes"] == "C1996", p["nodes"]
        # ASL3's report for its own link still connecting (to 1997), with
        # its other link after it.
        assert dict(params(asl3[7]["target"]))["nodes"] == "C1997,R1999"
        compared.append(compare(got[3], asl3[7], node="1997", host_header=host, same={
            "nodes": "C1996", "apprptuptime": "120", "keytime": "130", "totalkeyups": "0", "totaltxtime": "0",
            "totalexecdcommands": "1"}))
        seqnos = [int(dict(params(r.target))["seqno"]) for r in got]
        details.update(reports=compared, seqnos=seqnos)
        assert seqnos == [1, 2, 3, 4]
        await asyncio.sleep(0.5)
        log = dut.log_path.read_text()
        assert "statpost: node 1997 reports to a LOCAL receiver" in log
        assert len(re.findall(r"statpost: report \d+ \(link\): sent, HTTP 200", log)) == 4
        await dut.request("disconnect 1996", r"^(ok|error) \*11996")


# ---------------------------------------------------------------------------
# STP-02
# ---------------------------------------------------------------------------


@pytest.mark.scenario("STP-02")
async def test_STP_02_link_reports_match_asl3(make_dut, asl3, details):
    """Linked with ASL3's node 1998: within a second or so of each link
    coming up the node reports it (`T1998`, then after an unlink and a
    monitor-only link `R1998`), with the commands run so far counted, as
    ASL3 reported its link to 1999 (`T1999`, then `R1999`). A link going
    away brings no early report: the next one comes at the interval, with
    no links."""
    reports = asl3_reports()
    port = dut_port(0)
    host_t = os.environ.get("ASTERISM_ASL3", "127.0.0.1:4569")
    with StatpostReceiver() as rx, RegistrationMock(password=FAKE_PASSWORD, node="1997", port=port) as mock:
        dut = start(make_dut, "1997", port, rx, mock, interval=30, nodes={"1998": host_t, "1999": host_t})
        await wait_registered(dut)
        # The report due at start may have been dropped while registering.
        before = len(rx.received())
        host = f"127.0.0.1:{rx.port}"
        compared = []

        async def link(mode: str, letter: str, theirs: dict, commands: str):
            n = len(rx.received())
            digits = "*31998" if mode == "transceive" else "*21998"
            await dut.request(f"connect 1998 {mode}", rf"^ok \{digits}")
            st = await dut.wait_status(lambda s: any(l.get("id") == "1998" for l in s.get("legs", [])), 15)
            assert any(l.get("id") == "1998" for l in st.get("legs", [])), "no leg 1998"
            t_up = time.time()
            for _ in range(60):
                rs = rx.received()[n:]
                if any(f"nodes={letter}1998&" in r.target for r in rs):
                    break
                await asyncio.sleep(0.1)
            r = next((r for r in rx.received()[n:] if f"nodes={letter}1998&" in r.target), None)
            assert r is not None, f"no report with {letter}1998 within 6 s: {[x.target for x in rx.received()[n:]]}"
            assert r.t - t_up <= 2.5, f"the link was reported {r.t - t_up:.1f} s after it came up"
            mine = dict(params(r.target))
            compared.append(compare(r, theirs, node="1997", host_header=host, same={
                "nodes": f"{letter}1998", "apprptuptime": mine["apprptuptime"],
                "keytime": str(int(mine["apprptuptime"]) + 10), "totalkeyups": mine["totalkeyups"],
                "totaltxtime": mine["totaltxtime"], "totalexecdcommands": commands}))
            return r

        assert dict(params(reports[3]["target"]))["nodes"] == "T1999"
        await link("transceive", "T", reports[3], "1")
        await dut.request("disconnect 1998", r"^ok \*11998")
        await dut.wait_status(lambda s: not any(l.get("id") == "1998" for l in s.get("legs", [])), 15)
        await asl3.wait_nodes("1998", lambda n: not any("1997" in x for x in n), 15)
        await asyncio.sleep(2)
        assert dict(params(reports[5]["target"]))["nodes"] == "R1999"
        await link("monitor", "R", reports[5], "3")
        n = len(rx.received())
        t_gone = time.time()
        await dut.request("disconnect 1998", r"^ok \*11998")
        got = await wait_reports(rx, n + 1, 35)
        assert len(got) > n, "no report after the unlink within the 30 s interval"
        r = got[n]
        assert dict(params(r.target))["nodes"] == "", r.target
        details.update(reports=compared, after_unlink={"target": r.target, "after_s": round(r.t - t_gone, 1)},
                       dropped_before_registration=before == 0,
                       all_reports=[(round(x.t - t_gone, 1), x.target) for x in rx.received()])
        # Not brought forward by the unlink (the previous report was at most
        # a few seconds before it).
        assert r.t - t_gone >= 15, f"report {r.t - t_gone:.1f} s after the unlink: brought forward"


# ---------------------------------------------------------------------------
# STP-03
# ---------------------------------------------------------------------------


@pytest.mark.scenario("STP-03")
async def test_STP_03_nothing_posted_when_off(make_dut, details):
    """Statpost off (no `[statpost]`): a registered node sends nothing in
    10 simulated minutes. On but not registered (no registration mock):
    nothing is sent either, and the log says why."""
    port = dut_port(6)
    with StatpostReceiver() as rx, RegistrationMock(password=FAKE_PASSWORD, node="1997", port=port) as mock:
        dut = start(make_dut, "1997", port, None, mock, sim_clock=True)
        await wait_registered(dut)
        for _ in range(10):
            await dut.advance(60_000)
        await asyncio.sleep(1)
        off = len(rx.received())
        log_off = dut.log_path.read_text()
        dut.stop()
        dut2 = start(make_dut, "1997", port + 1, rx, None, sim_clock=True)
        for _ in range(10):
            await dut2.advance(60_000)
        await asyncio.sleep(1)
        unregistered = len(rx.received())
        log2 = dut2.log_path.read_text()
        details.update(requests_when_off=off, requests_when_unregistered=unregistered)
        assert off == 0, "a report was sent with statpost off"
        assert "statpost" not in log_off
        assert unregistered == 0, "a report was sent while not registered"
        assert "no [registration_mock], so nothing will be sent" in log2
        assert re.search(r"statpost: report 1 not sent: the node is not registered", log2)
        # Positive control: the receiver does record a request.
        import urllib.request
        with urllib.request.urlopen(rx.url + "?node=0", timeout=3) as resp:
            assert resp.status == 200
        assert len(rx.received()) == 1
