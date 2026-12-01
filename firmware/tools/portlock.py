"""One user of a board's serial port at a time.

On macOS two processes can open the same USB serial port. When `monitor` has
the port open while espflash writes to the board, espflash stalls: the monitor
reads the bytes espflash is waiting for (issue #62). So the tools take an
advisory lock per port:

- `monitor` holds it for as long as it runs;
- `flash`, `provision` (and any other tool that runs espflash) hold it while
  espflash runs.

A second tool that finds the lock taken refuses to start and names the
holder. The lock is `flock` on a small file in the temporary directory
($ASTERISM_LOCK_DIR overrides), so it is released when the holder exits, even
on a crash; a stale file never blocks anything. As a second check, before
writing to the board the tools also ask `lsof` whether any other process
(for example `screen` or a monitor started by hand) has the port open.

Command line (used by devenv's `flash`):
    portlock.py run [--port PORT] --purpose NAME -- COMMAND [ARGS...]
runs COMMAND while holding the lock(s), or exits 3 with the reason.
"""
from __future__ import annotations

import argparse
import fcntl
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ESPRESSIF_VID = 0x303A
BUSY_EXIT = 3


class PortBusy(Exception):
    """The port is in use by another process; the message names it."""


def espressif_ports() -> list[str]:
    """Espressif USB serial ports (macOS lists each device twice, as cu.* and
    tty.*; cu.* is preferred). Empty if pyserial is not installed."""
    try:
        from serial.tools import list_ports
    except ImportError:
        return []
    ports = [p.device for p in list_ports.comports() if p.vid == ESPRESSIF_VID]
    return [p for p in ports if "/cu." in p] or ports


def ports_for(port: str | None) -> list[str]:
    """The ports a tool will use: the one given, else $ESPFLASH_PORT, else
    every Espressif port present (espflash picks one of them)."""
    if port:
        return [port]
    if os.environ.get("ESPFLASH_PORT"):
        return [os.environ["ESPFLASH_PORT"]]
    return espressif_ports()


def lock_path(port: str, lock_dir: str | os.PathLike | None = None) -> Path:
    d = Path(lock_dir or os.environ.get("ASTERISM_LOCK_DIR") or tempfile.gettempdir())
    return d / f"asterism-port-{Path(port).name}.lock"


def open_by_others(port: str, ignore: set[int] | None = None) -> list[str]:
    """Processes other than this one (and `ignore`) that have `port` open,
    as `name (pid N)`, from lsof. Empty if lsof is missing."""
    if not shutil.which("lsof"):
        return []
    r = subprocess.run(["lsof", "-F", "pc", port], capture_output=True, text=True)
    skip = {os.getpid()} | (ignore or set())
    out, pid = [], None
    for line in r.stdout.splitlines():
        if line.startswith("p"):
            pid = int(line[1:])
        elif line.startswith("c") and pid is not None and pid not in skip:
            out.append(f"{line[1:]} (pid {pid})")
    return out


class PortLock:
    """Holds the advisory lock on one or more ports. Use as a context
    manager; raises PortBusy if any is taken."""

    def __init__(self, ports: list[str], purpose: str, lock_dir=None, check_open: bool = False):
        self.ports = ports
        self.purpose = purpose
        self.lock_dir = lock_dir
        self.check_open = check_open
        self.fds: list[int] = []

    def acquire(self) -> "PortLock":
        try:
            for port in self.ports:
                path = lock_path(port, self.lock_dir)
                fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o600)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    holder = os.read(fd, 200).decode("utf-8", "replace").strip() or "another process"
                    os.close(fd)
                    raise PortBusy(f"{port} is in use by {holder}. Stop it first (Ctrl+C in its terminal), then try again.")
                self.fds.append(fd)
                os.ftruncate(fd, 0)
                os.write(fd, f"{self.purpose} (pid {os.getpid()})".encode())
                if self.check_open:
                    others = open_by_others(port)
                    if others:
                        raise PortBusy(f"{port} is open in {', '.join(others)}. Close it first, then try again.")
        except BaseException:
            self.release()
            raise
        return self

    def release(self) -> None:
        for fd in self.fds:
            try:
                os.ftruncate(fd, 0)
                fcntl.flock(fd, fcntl.LOCK_UN)
            finally:
                os.close(fd)
        self.fds = []

    def __enter__(self) -> "PortLock":
        return self.acquire()

    def __exit__(self, *exc) -> None:
        self.release()


def main() -> int:
    ap = argparse.ArgumentParser(description="Run a command while holding the board's port lock.")
    sub = ap.add_subparsers(dest="cmd", required=True)
    run = sub.add_parser("run")
    run.add_argument("--port", default=None)
    run.add_argument("--purpose", required=True)
    run.add_argument("command", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        ap.error("no command given")
    try:
        with PortLock(ports_for(args.port), args.purpose, check_open=True):
            return subprocess.run(command).returncode
    except PortBusy as e:
        print(f"{args.purpose}: {e}", file=sys.stderr)
        return BUSY_EXIT


if __name__ == "__main__":
    sys.exit(main())
