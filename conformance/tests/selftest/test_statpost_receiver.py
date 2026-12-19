"""Self-tests of the local statpost receiver (statpost_receiver.py) and the
committed ASL3 statpost capture it recorded."""

from __future__ import annotations

import json
import socket
import urllib.error
import urllib.request
from pathlib import Path

from asterism_conformance.statpost_receiver import StatpostReceiver, parse_head

CAPTURE = Path(__file__).resolve().parents[2] / "captures" / "asl3" / "asl3-statpost-1998.requests.json"


def test_records_a_request_exactly():
    with StatpostReceiver() as rx:
        assert rx.url.startswith("http://127.0.0.1:") and rx.url.endswith("/uhandler")
        with socket.create_connection(("127.0.0.1", rx.port), timeout=3) as s:
            s.sendall(b"GET /uhandler?node=123456&nodes=T1999,R2000&keyed=0 HTTP/1.1\r\n"
                      b"Host: 127.0.0.1\r\nUser-Agent: test\r\nAccept: */*\r\n\r\n")
            reply = s.recv(1024)
        assert reply.startswith(b"HTTP/1.1 200 OK\r\n")
        (r,) = rx.received()
        assert (r.method, r.path, r.version, r.body) == ("GET", "/uhandler", "HTTP/1.1", b"")
        assert r.target == "/uhandler?node=123456&nodes=T1999,R2000&keyed=0"
        assert r.params() == [("node", "123456"), ("nodes", "T1999,R2000"), ("keyed", "0")]
        assert r.headers == [("Host", "127.0.0.1"), ("User-Agent", "test"), ("Accept", "*/*")]
        assert r.header("user-agent") == "test"
        d = r.as_dict()
        assert d["target"] == r.target and d["headers"][0] == ["Host", "127.0.0.1"]


def test_body_and_status():
    with StatpostReceiver(status=403) as rx:
        req = urllib.request.Request(rx.url, data=b"x=1", method="POST")
        try:
            urllib.request.urlopen(req, timeout=3)
            raise AssertionError("403 expected")
        except urllib.error.HTTPError as e:
            assert e.code == 403
        assert rx.received()[0].body == b"x=1"


def test_parse_head():
    m, t, v, h = parse_head(b"GET /a?b=1 HTTP/1.0\r\nX:  y \r\n")
    assert (m, t, v, h) == ("GET", "/a?b=1", "HTTP/1.0", [("X", "y")])


def test_the_asl3_capture():
    reports = json.loads(CAPTURE.read_text())
    assert len(reports) == 9
    for i, r in enumerate(reports, 1):
        assert r["method"] == "GET" and r["body"] == "" and r["version"] == "HTTP/1.1"
        assert [h for h, _ in r["headers"]] == ["Host", "User-Agent", "Accept"]
        q = dict(kv.split("=", 1) for kv in r["target"].split("?", 1)[1].split("&"))
        assert q["node"] == "1998" and q["seqno"] == str(i)
        assert abs(int(q["time"]) - r["t"]) < 2
        # Statpost carries no secret: nothing that looks like one.
        assert not any(k in r["target"].lower() for k in ("pass", "secret", "key="))
    nodes = [dict(kv.split("=", 1) for kv in r["target"].split("?", 1)[1].split("&"))["nodes"] for r in reports]
    assert nodes == ["", "", "", "T1999", "T1999", "R1999", "R1999", "C1997,R1999", ""]
