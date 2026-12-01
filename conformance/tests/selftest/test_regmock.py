"""Self-tests of the registration mock (regmock.py) with a plain urllib
client: contract checks, redaction and every mode."""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.request

import pytest

from asterism_conformance.regmock import REDACTED, RegistrationMock, check_contract

NODE = "123456"
FAKE_PASSWORD = "not-a-real-node-password-selftest"


def body(node=NODE, passwd=FAKE_PASSWORD, port=4570, **extra) -> bytes:
    entry = {"node": node, "passwd": passwd, "remote": 0, **extra}
    return json.dumps({"port": port, "data": {"nodes": {node: entry}}}).encode()


def post(url: str, data: bytes, timeout: float = 3.0, ctype: str = "application/json"):
    req = urllib.request.Request(url, data=data, method="POST", headers={"Content-Type": ctype})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def test_contract_checks():
    assert check_contract(body(), "application/json", "POST", node=NODE, port=4570)[0] == []
    bad = {
        "wrong method": check_contract(body(), "application/json", "GET")[0],
        "wrong type": check_contract(body(), "text/plain", "POST")[0],
        "not json": check_contract(b"port=1", "application/json", "POST")[0],
        "wrong port": check_contract(body(), "application/json", "POST", port=4569)[0],
        "wrong node": check_contract(body(), "application/json", "POST", node="654321")[0],
        "node mismatch": check_contract(
            json.dumps({"port": 1, "data": {"nodes": {NODE: {"node": "1", "passwd": "x", "remote": 0}}}}).encode(),
            "application/json", "POST")[0],
        "remote": check_contract(
            json.dumps({"port": 1, "data": {"nodes": {NODE: {"node": NODE, "passwd": "x", "remote": 1}}}}).encode(),
            "application/json", "POST")[0],
        "extra member": check_contract(body(extra=1), "application/json", "POST")[0],
        "empty password": check_contract(body(passwd=""), "application/json", "POST")[0],
    }
    for why, problems in bad.items():
        assert problems, why


def test_ok_reply_redacts_and_checks_the_password():
    with RegistrationMock(password=FAKE_PASSWORD, node=NODE, port=4570, refresh_sequence=[16], refresh=20,
                          ipaddr="192.0.2.7") as mock:
        status, raw = post(mock.url, body())
        assert status == 200
        reply = json.loads(raw)
        assert reply["ipaddr"] == "192.0.2.7" and reply["port"] == 4570 and reply["refresh"] == 16
        assert "data" in reply
        assert json.loads(post(mock.url, body(passwd="wrong-fake-password"))[1])["refresh"] == 20
        recs = mock.records()
    assert [r["passwd_matches"] for r in recs] == [True, False]
    assert recs[0]["problems"] == []
    assert recs[0]["body"]["data"]["nodes"][NODE]["passwd"] == REDACTED
    assert recs[0]["passwd_len"] == len(FAKE_PASSWORD)
    assert FAKE_PASSWORD not in json.dumps(recs)


def test_failure_modes():
    with RegistrationMock(node=NODE, port=4570, hold_s=1.0) as mock:
        mock.set_mode("http_5xx")
        assert post(mock.url, body())[0] == 503
        mock.set_mode("malformed")
        status, raw = post(mock.url, body())
        assert status == 200
        with pytest.raises(ValueError):
            json.loads(raw)
        mock.set_mode("no_address")
        assert "ipaddr" not in json.loads(post(mock.url, body())[1])
        mock.set_mode("timeout")
        t = time.monotonic()
        with pytest.raises(OSError):
            post(mock.url, body(), timeout=0.3)
        assert time.monotonic() - t < 1.0
        url = mock.url
        mock.set_mode("down")
        with pytest.raises(OSError):
            post(url, body(), timeout=1.0)
        mock.set_mode("ok")
        assert mock.url == url, "the mock comes back on the same port"
        assert post(url, body())[0] == 200
        modes = [r["mode"] for r in mock.records()]
    assert modes == ["http_5xx", "malformed", "no_address", "timeout", "ok"]
