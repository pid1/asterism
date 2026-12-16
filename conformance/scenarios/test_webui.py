"""LAN web UI and nodectl scenarios against a managed asterism-host with `[webui]` on.

The host serves the board's pages (status, login, settings, password,
firmware) on 127.0.0.1 with loopback allowed. These scenarios drive it over
plain HTTP with the standard library, as a browser would: cookies, the CSRF
token in every form, and the rules the pages promise (no secret in any
response, the default-password warning and firmware gate).

Needs ASTERISM_HOST_BIN (skips without it); no ASL3 VM, no network.
"""

from __future__ import annotations

import http.client
import json
import os
import re
import socket
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path

import pytest

FAKE_NODE_PASSWORD = "conformance-fake-node-password-5150"
NEW_ADMIN = "conformance-admin-pass-7"
NODECTL = Path(__file__).resolve().parents[2] / "firmware" / "tools" / "nodectl.py"


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Browser:
    def __init__(self, port: int):
        self.port = port
        self.cookies: dict[str, str] = {}

    def request(self, method: str, path: str, form: dict[str, str] | None = None,
                headers: dict[str, str] | None = None) -> tuple[int, dict[str, str], str]:
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        h = {"Host": f"127.0.0.1:{self.port}"}
        if self.cookies:
            h["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        body = None
        if form is not None:
            body = urllib.parse.urlencode(form)
            h["Content-Type"] = "application/x-www-form-urlencoded"
        h.update(headers or {})
        conn.request(method, path, body=body, headers=h)
        r = conn.getresponse()
        data = r.read()
        for name, value in r.getheaders():
            if name.lower() == "set-cookie":
                kv, _, attrs = value.partition(";")
                assert "HttpOnly" in attrs and "SameSite=Strict" in attrs, value
                k, _, v = kv.partition("=")
                if "Max-Age=0" in attrs:
                    self.cookies.pop(k, None)
                else:
                    self.cookies[k] = v
        conn.close()
        text = data.decode("utf-8", "replace") if r.getheader("Content-Encoding") != "gzip" else ""
        hdrs = {k.lower(): v for k, v in r.getheaders()}
        for secret in (FAKE_NODE_PASSWORD, NEW_ADMIN):
            assert secret not in text, f"secret in the response to {method} {path}"
        return r.status, hdrs, text

    def login(self, password: str) -> int:
        self.request("GET", "/login")
        token = self.cookies.get("login_csrf", "")
        status, _, _ = self.request("POST", "/login", {"csrf": token, "password": password})
        return status


def csrf_of(page: str) -> str:
    m = re.search(r'name="csrf" value="([0-9a-f]{32})"', page)
    assert m, "no CSRF field"
    return m.group(1)


@pytest.fixture
def webui(tmp_path: Path):
    binary = os.environ.get("ASTERISM_HOST_BIN")
    if not binary:
        pytest.skip("ASTERISM_HOST_BIN is not set")
    port = free_port()
    cfg = tmp_path / "webui.toml"
    cfg.write_text(
        'bind = "127.0.0.1"\n'
        f"port = {free_port()}\n"
        "node = 123456\n"
        'auth = "none"\n'
        "[webui]\n"
        "enable = true\n"
        f"port = {port}\n"
    )
    log = open(tmp_path / "host.log", "w")
    proc = subprocess.Popen([binary, "--config", str(cfg)], stdout=log, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + 10
        while True:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
                break
            except OSError:
                if proc.poll() is not None or time.monotonic() > deadline:
                    pytest.fail("asterism-host with [webui] did not start: " + (tmp_path / "host.log").read_text())
                time.sleep(0.1)
        yield port
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        log.close()


@pytest.mark.scenario("WEB-01")
def test_status_open_admin_behind_login(webui):
    b = Browser(webui)
    status, h, text = b.request("GET", "/")
    assert status == 200
    assert "node 123456" in text and "Links" in text
    assert "still the default" in text
    assert "default-src 'none'" in h["content-security-policy"]
    status, h, _ = b.request("GET", "/settings")
    assert status == 303 and h["location"] == "/login"
    status, h, _ = b.request("GET", "/app.css")
    assert status == 200 and h["content-encoding"] == "gzip"
    # A name only public DNS could give (DNS rebinding) is refused.
    status, _, _ = b.request("GET", "/", headers={"Host": "rebind.example.com"})
    assert status == 400


@pytest.mark.scenario("WEB-02")
def test_login_csrf_and_secrets(webui):
    b = Browser(webui)
    # No login token: refused.
    status, _, _ = b.request("POST", "/login", {"password": "asterism"})
    assert status == 403 and "session" not in b.cookies
    assert b.login("wrong-password") == 403 and "session" not in b.cookies
    assert b.login("asterism") == 303 and "session" in b.cookies
    status, _, page = b.request("GET", "/settings")
    assert status == 200
    csrf = csrf_of(page)
    form = {"wifi_ssid": "example-network", "node_number": "123456", "allow_same_nat": "on", "webui": "on",
            "node_password": FAKE_NODE_PASSWORD}
    # Without the session's CSRF token nothing is stored.
    status, _, _ = b.request("POST", "/settings", {**form, "csrf": "0" * 32})
    assert status == 403
    # From another site: refused by Origin.
    status, _, _ = b.request("POST", "/settings", {**form, "csrf": csrf}, headers={"Origin": "http://evil.example.com"})
    assert status == 403
    status, _, text = b.request("POST", "/settings", {**form, "csrf": csrf})
    assert status == 200 and "Saved" in text
    status, _, text = b.request("GET", "/settings")
    assert "> Set</span>" in text
    status, h, export = b.request("GET", "/config.json")
    assert status == 200 and h["content-type"] == "application/json"
    assert "node_password" not in export and '"version": 1' in export


@pytest.mark.scenario("WEB-03")
def test_default_password_gate_and_change(webui):
    b = Browser(webui)
    assert b.login("asterism") == 303
    _, _, text = b.request("GET", "/firmware")
    assert "need the admin password changed first" in text
    _, _, page = b.request("GET", "/password")
    status, _, text = b.request("POST", "/password", {
        "csrf": csrf_of(page), "current": "asterism", "new": NEW_ADMIN, "confirm": NEW_ADMIN})
    assert status == 200 and "Password changed" in text
    assert "still the default" not in text
    _, _, text = b.request("GET", "/firmware")
    assert "need the admin password changed first" not in text
    fresh = Browser(webui)
    assert fresh.login("asterism") == 403
    assert fresh.login(NEW_ADMIN) == 303


def wait_tcp(port: int, proc: subprocess.Popen, log: Path) -> None:
    deadline = time.monotonic() + 10
    while True:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
            return
        except OSError:
            if proc.poll() is not None or time.monotonic() > deadline:
                pytest.fail("asterism-host did not start: " + log.read_text())
            time.sleep(0.1)


def free_udp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.fixture
def pair(tmp_path: Path):
    """Two hosts that know each other: 123456 (controlled) and 654321."""
    binary = os.environ.get("ASTERISM_HOST_BIN")
    if not binary:
        pytest.skip("ASTERISM_HOST_BIN is not set")
    iax = {"123456": free_udp_port(), "654321": free_udp_port()}
    web = {n: free_port() for n in iax}
    procs = []
    try:
        for n in iax:
            other = next(o for o in iax if o != n)
            cfg = tmp_path / f"{n}.toml"
            cfg.write_text(
                'bind = "127.0.0.1"\n'
                f"port = {iax[n]}\n"
                f"node = {n}\n"
                'auth = "asl-node"\n'
                "[nodes]\n"
                f'{other} = "127.0.0.1:{iax[other]}"\n'
                "[webui]\n"
                "enable = true\n"
                f"port = {web[n]}\n"
            )
            log = tmp_path / f"{n}.log"
            with open(log, "w") as out:
                p = subprocess.Popen([binary, "--config", str(cfg)], stdout=out,
                                     stderr=subprocess.STDOUT)
            procs.append(p)
            wait_tcp(web[n], p, log)
        yield web
    finally:
        for p in procs:
            p.terminate()
            p.wait(timeout=5)


def nodectl(port: int, tmp_path: Path, *args: str, password: str | None = NEW_ADMIN
            ) -> tuple[int, dict]:
    env = {k: v for k, v in os.environ.items() if not k.startswith("ASTERISM_")}
    env["XDG_CONFIG_HOME"] = str(tmp_path / "config")
    if password:
        env["ASTERISM_ADMIN_PASSWORD"] = password
    r = subprocess.run([sys.executable, str(NODECTL), "--host", f"127.0.0.1:{port}", "--json", *args],
                       capture_output=True, text=True, env=env, timeout=60,
                       stdin=subprocess.DEVNULL)
    assert not r.stderr, r.stderr
    assert NEW_ADMIN not in r.stdout
    return r.returncode, json.loads(r.stdout)


@pytest.mark.scenario("WEB-04")
def test_nodectl_controls_links(pair, tmp_path):
    port, far = pair["123456"], pair["654321"]
    links = lambda p: {x["name"]: x["mode"] for x in nodectl(p, tmp_path, "status", password=None)[1]["status"]["links"]
                       if x["kind"].startswith("node")}

    # Status is open; everything else needs the password, then a changed one.
    rc, r = nodectl(port, tmp_path, "status", password=None)
    assert rc == 0 and r["status"]["node"] == "123456" and r["status"]["default_password"]
    rc, r = nodectl(port, tmp_path, "monitor", "654321", password=None)
    assert rc == 4 and "nodectl login" in r["message"]
    rc, r = nodectl(port, tmp_path, "login", password=None)
    assert rc == 4 and "terminal" in r["message"]
    rc, r = nodectl(port, tmp_path, "monitor", "654321", password="asterism")
    assert rc == 1 and "change the admin password first" in r["message"]
    assert links(port) == {}

    b = Browser(port)
    b.login("asterism")
    _, _, page = b.request("GET", "/password")
    b.request("POST", "/password", {
        "csrf": csrf_of(page), "current": "asterism", "new": NEW_ADMIN, "confirm": NEW_ADMIN})

    rc, _ = nodectl(port, tmp_path, "monitor", "654321", password="a-wrong-password")
    assert rc == 4 and links(port) == {}

    # Listen only, then two-way, then down; the far node sees the link.
    rc, r = nodectl(port, tmp_path, "monitor", "654321")
    assert rc == 0, r
    assert links(port) == {"654321": "monitor"} and "123456" in links(far)
    rc, r = nodectl(port, tmp_path, "monitor", "654321")
    assert rc == 0 and "already" in r["message"]
    rc, r = nodectl(port, tmp_path, "transceive", "654321")
    assert rc == 0 and links(port) == {"654321": "transceive"}
    rc, r = nodectl(port, tmp_path, "unlink", "654321")
    assert rc == 0 and links(port) == {}
    rc, r = nodectl(port, tmp_path, "monitor", "654321")
    assert rc == 0, r
    rc, r = nodectl(port, tmp_path, "unlink", "--all")
    assert rc == 0 and links(port) == {}

    # Refusals come back in the node's words.
    rc, r = nodectl(port, tmp_path, "monitor", "199999")
    assert rc == 1 and "not found" in r["message"]
    rc, r = nodectl(port, tmp_path, "monitor", "12")
    assert rc == 2

    # Settings: read, change, and no secret on the command line.
    rc, r = nodectl(port, tmp_path, "set", "link_allowlist=654321,1998",
                    "announce=false", "wifi_ssid=example-network")
    assert rc == 0, r
    rc, r = nodectl(port, tmp_path, "settings")
    assert rc == 0 and r["settings"]["link_allowlist"] == "654321,1998"
    assert r["settings"]["announce"] is False and r["settings"]["node_number"] == "123456"
    rc, r = nodectl(port, tmp_path, "set", "link_allowlist=not-a-node")
    assert rc == 1 and r["message"] and "<" not in r["message"] and "class=" not in r["message"]
    rc, r = nodectl(port, tmp_path, "set", "wifi_pass=conformance-not-real")
    assert rc == 2 and "secret" in r["message"] and "not-real" not in r["message"]


@pytest.mark.scenario("WEB-04")
def test_nodectl_login_saves_a_private_file_and_stays_on_the_lan(pair, tmp_path, monkeypatch, capsys):
    import importlib.util
    spec = importlib.util.spec_from_file_location("nodectl", NODECTL)
    ctl = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ctl)
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    for k in ("ASTERISM_HOST", "ASTERISM_ADMIN_PASSWORD"):
        monkeypatch.delenv(k, raising=False)
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True, raising=False)
    monkeypatch.setattr(ctl.getpass, "getpass", lambda prompt: "asterism")
    host = f"127.0.0.1:{pair['123456']}"
    assert ctl.main(["login", host]) == 0
    saved = tmp_path / "config" / "asterism" / "nodes.json"
    assert saved.stat().st_mode & 0o777 == 0o600
    # The saved node is now the default one.
    assert ctl.main(["settings"]) == 0
    assert ctl.main(["logout"]) == 0
    assert "asterism" not in json.loads(saved.read_text())["nodes"]
    assert ctl.main(["settings"]) == 2
    # A public address is refused before anything is sent to it.
    assert ctl.main(["status", "--host", "203.0.113.5"]) == 2
    assert "private network" in capsys.readouterr().err
