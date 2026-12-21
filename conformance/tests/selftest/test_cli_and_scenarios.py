"""The CLI, and the DUT scenarios run against the scripted server as a stand-in DUT."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]  # conformance/
USER, SECRET = "demo-client", "demo-secret-abcdefghijklmnop"
LINK_SCENARIOS = ("TOK-03", "LNK-01", "LNK-02", "LNK-03", "LNK-04", "LNK-05", "LNK-06", "TXT-01", "CLI-02", "BR-01", "BR-02",
                  "REL-01", "REL-02", "TOK-01", "REG-01", "REG-02", "COD-01", "COD-02",
                  "STP-01", "STP-02", "STP-03",
                  # scenarios/test_clients.py (managed DUT as well)
                  "CLI-03", "AUTH-01",
                  "ANN-01", "ANN-02",
                  "WEB-01", "WEB-02", "WEB-03", "WEB-04",
                  # scenarios/test_radio.py (managed DUT with a simulated radio)
                  "TOT-01", "ID-01", "DTM-01")


def _free_udp_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _env(**extra) -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith("ASTERISM_")}
    env["PYTHONPATH"] = str(ROOT) + os.pathsep + env.get("PYTHONPATH", "")
    env.update(extra)
    return env


def _start_server(port: int, *args: str) -> subprocess.Popen:
    p = subprocess.Popen(
        [sys.executable, "-m", "asterism_conformance.peer", "server", "--bind", "127.0.0.1",
         "--port", str(port), *args],
        cwd=ROOT, env=_env(), stderr=subprocess.PIPE, text=True,
    )
    line = p.stderr.readline()  # "listening on ..." once the socket is bound
    assert "listening" in line, line
    return p


def _stop(p: subprocess.Popen) -> str:
    p.terminate()
    try:
        _, err = p.communicate(timeout=5)
    except subprocess.TimeoutExpired:
        p.kill()
        _, err = p.communicate()
    return err


def test_cli_client_against_cli_server(tmp_path):
    port = _free_udp_port()
    srv = _start_server(port, "--user", USER, "--secret", SECRET, "--media", "echo")
    try:
        out = subprocess.run(
            [sys.executable, "-m", "asterism_conformance.peer", "client", "--bind", "127.0.0.1",
             "--target", f"127.0.0.1:{port}", "--user", USER, "--secret", SECRET, "--number", "123456",
             "--tone", "1000", "--seconds", "1", "--dtmf", "*3", "--record", str(tmp_path / "rx.wav"),
             "--trace", str(tmp_path / "c.jsonl"), "--pcap", str(tmp_path / "c.pcap")],
            cwd=ROOT, env=_env(), capture_output=True, text=True, timeout=30,
        )
        time.sleep(0.6)  # let the server print its per-call summary line
    finally:
        err = _stop(srv)
    assert out.returncode == 0, out.stderr
    assert "connect: accepted" in out.stderr and "hangup acked: True" in out.stderr
    assert (tmp_path / "rx.wav").stat().st_size > 1000
    assert (tmp_path / "c.pcap").stat().st_size > 1000
    assert sum(1 for _ in open(tmp_path / "c.jsonl")) > 50
    assert "dtmf='*3'" in err, err


@pytest.mark.parametrize("auth_mode", ["md5", "none"])
def test_scenarios_against_scripted_server(tmp_path, auth_mode):
    """Runs scenarios/ in a child pytest against the scripted server. This checks
    the scenarios themselves, not any real implementation."""
    port = _free_udp_port()
    if auth_mode == "none":
        srv = _start_server(port, "--auth", "none")
        env = _env(ASTERISM_DUT=f"127.0.0.1:{port}", ASTERISM_DUT_AUTH="none",
                   ASTERISM_BIND="127.0.0.1", ASTERISM_REPORT=str(tmp_path / "report.json"))
        expect = {"TOK-02": "pass", "AUTH-00": "pass", "CLI-01": "skip", "HAR-CALL-01": "skip"}
    else:
        srv = _start_server(port, "--user", USER, "--secret", SECRET)
        env = _env(ASTERISM_DUT=f"127.0.0.1:{port}", ASTERISM_DUT_USER=USER, ASTERISM_DUT_SECRET=SECRET,
                   ASTERISM_BIND="127.0.0.1", ASTERISM_REPORT=str(tmp_path / "report.json"))
        expect = {"TOK-02": "pass", "AUTH-00": "skip", "CLI-01": "pass", "HAR-CALL-01": "pass"}
    # Link scenarios need a managed asterism-host (ASTERISM_HOST_BIN), which
    # _env() strips: they must skip cleanly here.
    expect.update({s: "skip" for s in LINK_SCENARIOS})
    # BR-03 is long and opt-in (ASTERISM_BR03=1): it skips here.
    expect["BR-03"] = "skip"
    try:
        # Not AUD-01: it needs a DUT that bridges two callers, which the
        # scripted server does not. test_audio.py tests its measurements.
        out = subprocess.run([sys.executable, "-m", "pytest", "scenarios", "-q", "-p", "no:cacheprovider",
                              "--ignore=scenarios/test_audio_quality.py"],
                             cwd=ROOT, env=env, capture_output=True, text=True, timeout=120)
    finally:
        _stop(srv)
    report = json.loads((tmp_path / "report.json").read_text())
    got = {r["scenario"]: r["result"] for r in report["results"]}
    assert got == expect, out.stdout[-3000:]
    for r in report["results"]:
        if r["result"] != "skip":
            assert r["trace"] and Path(r["trace"]).exists()
            assert r["pcap"] and Path(r["pcap"]).exists()
            assert r["duration_s"] > 0
