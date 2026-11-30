"""pytest plugin: scenario markers, per-test traces and the JSON conformance report.

Mark a test with ``@pytest.mark.scenario("TOK-02")``. Every marked test gets a
row in the report: scenario id, outcome (pass/fail/skip), duration, trace and
pcap paths, and the failure message.

Report location: ``--conformance-report PATH``, else ``$ASTERISM_REPORT``, else
``<rootdir>/reports/conformance-report.json``. Traces go next to it in
``traces/``.
"""

from __future__ import annotations

import json
import os
import platform
import re
import time
from datetime import datetime, timezone
from pathlib import Path

import pytest

from . import __version__
from .trace import Trace

_RESULTS_KEY = pytest.StashKey[list]()
_START_KEY = pytest.StashKey[float]()


def pytest_addoption(parser):
    g = parser.getgroup("asterism-conformance")
    g.addoption("--conformance-report", default=None, help="where to write the JSON conformance report")


def pytest_configure(config):
    config.addinivalue_line("markers", "scenario(id): conformance scenario ID from the catalog in docs/conformance.md")
    config.stash[_RESULTS_KEY] = []
    config.stash[_START_KEY] = time.time()


def report_path(config) -> Path:
    p = config.getoption("--conformance-report") or os.environ.get("ASTERISM_REPORT")
    if p:
        return Path(p)
    return Path(config.rootpath) / "reports" / "conformance-report.json"


def scenario_id(item) -> str | None:
    m = item.get_closest_marker("scenario")
    return str(m.args[0]) if m and m.args else None


@pytest.fixture
def scenario_trace(request):
    """A Trace (JSON lines + pcap) named after the test's scenario ID."""
    sid = scenario_id(request.node) or "unscenario"
    base = report_path(request.config).parent / "traces"
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S")
    slug = re.sub(r"[^A-Za-z0-9_.-]+", "_", f"{sid}-{request.node.name}")[:120]
    trace = Trace(base / f"{slug}-{stamp}.jsonl", base / f"{slug}-{stamp}.pcap", name=sid)
    request.node.user_properties.append(("trace", str(trace.jsonl_path)))
    request.node.user_properties.append(("pcap", str(trace.pcap_path)))
    yield trace
    trace.close()


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_makereport(item, call):
    outcome = yield
    rep = outcome.get_result()
    sid = scenario_id(item)
    if sid is None:
        return
    # one row per test: the call phase, or setup if it was skipped/errored there
    if rep.when == "call" or (rep.when == "setup" and not rep.passed):
        props = dict(item.user_properties)
        if rep.passed:
            result = "pass"
        elif rep.skipped:
            result = "skip"
        else:
            result = "fail" if rep.when == "call" else "error"
        msg = None
        if rep.skipped and isinstance(rep.longrepr, tuple):
            msg = str(rep.longrepr[2])
        elif not rep.passed:
            msg = (rep.longreprtext or "").strip().splitlines()[-1:] or None
            msg = msg[0] if msg else None
        item.config.stash[_RESULTS_KEY].append(
            {
                "scenario": sid,
                "test": item.nodeid,
                "result": result,
                "duration_s": round(rep.duration, 3),
                "trace": props.get("trace"),
                "pcap": props.get("pcap"),
                "details": props.get("details"),
                "message": msg,
            }
        )


def pytest_sessionfinish(session, exitstatus):
    results = session.config.stash.get(_RESULTS_KEY, [])
    if not results:
        return
    path = report_path(session.config)
    path.parent.mkdir(parents=True, exist_ok=True)
    counts: dict[str, int] = {}
    for r in results:
        counts[r["result"]] = counts.get(r["result"], 0) + 1
    report = {
        "harness": "asterism-conformance",
        "harness_version": __version__,
        "generated": datetime.now(timezone.utc).isoformat(),
        "started": datetime.fromtimestamp(session.config.stash[_START_KEY], timezone.utc).isoformat(),
        "dut": os.environ.get("ASTERISM_DUT"),
        "dut_auth": os.environ.get("ASTERISM_DUT_AUTH"),
        "python": platform.python_version(),
        "summary": counts,
        "results": results,
    }
    path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
