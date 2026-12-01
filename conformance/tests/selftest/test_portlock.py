"""Self-test: the board port lock (firmware/tools/portlock.py) that keeps
`monitor` and the flashing tools off the serial port at the same time."""
from __future__ import annotations

import importlib.util
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[3] / "firmware" / "tools"
PORTLOCK = TOOLS / "portlock.py"


def load():
    spec = importlib.util.spec_from_file_location("asterism_portlock", PORTLOCK)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture
def pl(tmp_path, monkeypatch):
    monkeypatch.setenv("ASTERISM_LOCK_DIR", str(tmp_path))
    monkeypatch.delenv("ESPFLASH_PORT", raising=False)
    return load()


PORT = "/dev/cu.usbmodem-example"


def holder(tmp_path: Path, purpose: str, port: str = PORT) -> subprocess.Popen:
    """Another process holding the lock until killed."""
    code = (
        f"import sys; sys.path.insert(0, {str(TOOLS)!r}); import portlock, time; "
        f"l = portlock.PortLock([{port!r}], {purpose!r}).acquire(); print('held', flush=True); time.sleep(60)"
    )
    p = subprocess.Popen([sys.executable, "-c", code], stdout=subprocess.PIPE, text=True,
                         env={"ASTERISM_LOCK_DIR": str(tmp_path), "PATH": "/usr/bin:/bin"})
    assert p.stdout.readline().strip() == "held"
    return p


def test_second_user_is_refused_and_told_who_holds_it(pl, tmp_path):
    p = holder(tmp_path, "monitor")
    try:
        with pytest.raises(pl.PortBusy) as e:
            pl.PortLock([PORT], "provision").acquire()
        msg = str(e.value)
        assert PORT in msg and "monitor" in msg and f"pid {p.pid}" in msg
    finally:
        p.kill()
        p.wait()


def test_lock_is_free_again_when_the_holder_exits(pl, tmp_path):
    p = holder(tmp_path, "monitor")
    p.kill()  # no clean release: the OS drops the flock with the process
    p.wait()
    with pl.PortLock([PORT], "flash"):
        pass


def test_release_and_reacquire_in_one_process(pl):
    a = pl.PortLock([PORT], "monitor").acquire()
    with pytest.raises(pl.PortBusy):
        pl.PortLock([PORT], "flash").acquire()
    a.release()
    with pl.PortLock([PORT], "flash"):
        pass


def test_ports_are_independent_and_all_or_nothing(pl):
    other = "/dev/cu.usbmodem-other"
    a = pl.PortLock([PORT], "monitor").acquire()
    with pl.PortLock([other], "flash"):
        pass
    # Locking both fails as a whole and leaves `other` free.
    with pytest.raises(pl.PortBusy):
        pl.PortLock([other, PORT], "flash").acquire()
    with pl.PortLock([other], "flash"):
        pass
    a.release()


def test_ports_for(pl, monkeypatch):
    assert pl.ports_for("/dev/x") == ["/dev/x"]
    monkeypatch.setenv("ESPFLASH_PORT", "/dev/y")
    assert pl.ports_for(None) == ["/dev/y"]


def test_run_refuses_while_held_and_runs_when_free(tmp_path):
    env = {"ASTERISM_LOCK_DIR": str(tmp_path), "PATH": "/usr/bin:/bin"}
    cmd = [sys.executable, str(PORTLOCK), "run", "--port", PORT, "--purpose", "flash", "--",
           sys.executable, "-c", "import sys; sys.exit(7)"]
    r = subprocess.run(cmd, env=env, capture_output=True, text=True)
    assert r.returncode == 7  # ran, and its exit status is passed on
    p = holder(tmp_path, "monitor")
    try:
        r = subprocess.run(cmd, env=env, capture_output=True, text=True)
        assert r.returncode == 3
        assert "flash:" in r.stderr and "in use by monitor" in r.stderr
    finally:
        p.kill()
        p.wait()


@pytest.mark.skipif(shutil.which("lsof") is None, reason="lsof not installed")
def test_open_by_others_sees_a_process_without_the_lock(pl, tmp_path):
    # A stand-in for the port: another process that just has it open (like
    # `screen` would), without taking the lock.
    dev = tmp_path / "fake-port"
    dev.write_text("")
    p = subprocess.Popen([sys.executable, "-c", f"f = open({str(dev)!r}); print('open', flush=True); import time; time.sleep(60)"],
                         stdout=subprocess.PIPE, text=True)
    try:
        assert p.stdout.readline().strip() == "open"
        deadline = time.monotonic() + 5
        while not pl.open_by_others(str(dev)) and time.monotonic() < deadline:
            time.sleep(0.1)
        assert any(f"pid {p.pid}" in h for h in pl.open_by_others(str(dev)))
        with pytest.raises(pl.PortBusy) as e:
            pl.PortLock([str(dev)], "provision", check_open=True).acquire()
        assert f"pid {p.pid}" in str(e.value)
        # The lock itself was given back.
        with pl.PortLock([str(dev)], "provision"):
            pass
    finally:
        p.kill()
        p.wait()
