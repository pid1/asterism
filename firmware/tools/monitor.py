#!/usr/bin/env python3
"""Serial console for ESP32-S3 boards on the native USB Serial/JTAG port.

By default it attaches to the running chip WITHOUT restarting it: the port is
opened raw, with HUPCL cleared, and the DTR and RTS lines are never set, so
no reset edge reaches the chip. Output starts wherever the chip is; the node
prints a status line every 60 s.

With `--reset` it first restarts the chip through `espflash reset` (the same
reset espflash does after flashing) and then attaches the same way, so the
output starts with the boot log.

Why: restarting the ESP32-S3 by toggling DTR/RTS when the port is opened
(what this tool used to do) left the board's USB console dead several times
on macOS: the bootloader's log ran to `boot: Disabling RNG early entropy
source...` and then nothing, and the USB port answered nothing more (no
console, no reset, no flashing) until it was unplugged, while the node itself
kept running. Ten resets through espflash and ten attach/detach cycles of
this tool did not reproduce it, but it has since followed two host resets
about 2 s apart (espflash's reset after a write, then `espflash reset`), so
keep resets few and at least 10 s apart (issue #62).

It holds the board's port lock (portlock.py) while it runs, so `flash` and
`provision` refuse to start instead of stalling: on macOS both can open the
port, and the monitor would read the bytes espflash waits for. Stop the
monitor before flashing.

    monitor.py [--port PORT] [--seconds N] [--log FILE] [--reset]

The port defaults to $ESPFLASH_PORT, else the only Espressif USB device
(VID 0x303a). Ctrl+C quits. It refuses to start while another tool holds
the port.
"""

import argparse
import os
import select
import subprocess
import sys
import termios
import time

from portlock import BUSY_EXIT, PortBusy, PortLock, ports_for


def find_port() -> str:
    ports = ports_for(None)
    if len(ports) != 1:
        sys.exit(f"monitor: found {len(ports)} Espressif ports {ports}; pass --port")
    return ports[0]


def attach(port: str, wait: float = 10.0) -> int:
    """Opens `port` read-only and raw without touching DTR/RTS. Waits up to
    `wait` seconds for it to appear (it re-enumerates while the chip resets)."""
    deadline = time.monotonic() + wait
    while True:
        try:
            fd = os.open(port, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
            break
        except OSError:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.1)
    attrs = termios.tcgetattr(fd)
    # cflag: no hang-up (and so no line change) on close; ignore modem lines.
    attrs[2] = (attrs[2] & ~termios.HUPCL) | termios.CLOCAL | termios.CREAD
    # lflag: raw input.
    attrs[3] &= ~(termios.ICANON | termios.ECHO | termios.ISIG)
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    return fd


def espflash_reset(port: str) -> None:
    r = subprocess.run(["espflash", "reset", "--port", port], stdout=subprocess.DEVNULL)
    if r.returncode != 0:
        sys.exit(f"monitor: espflash reset failed (exit {r.returncode})")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--port")
    ap.add_argument("--seconds", type=float, help="stop after this long")
    ap.add_argument("--log", help="also write the output to this file")
    ap.add_argument("--reset", action="store_true",
                    help="restart the chip through `espflash reset` first (output starts with the boot log)")
    args = ap.parse_args()

    port = args.port or find_port()
    lock = PortLock([port], "monitor", check_open=True)
    try:
        lock.acquire()
    except PortBusy as e:
        print(f"monitor: {e}", file=sys.stderr)
        sys.exit(BUSY_EXIT)
    if args.reset:
        print(f"monitor: restarting through espflash reset on {port}", file=sys.stderr)
        espflash_reset(port)
    print(f"monitor: {port}, attached without restarting (Ctrl+C quits)", file=sys.stderr)
    fd = attach(port)
    log = open(args.log, "wb") if args.log else None
    end = time.monotonic() + args.seconds if args.seconds else None
    out = sys.stdout.buffer
    try:
        while end is None or time.monotonic() < end:
            ready, _, _ = select.select([fd], [], [], 0.2)
            if not ready:
                continue
            try:
                data = os.read(fd, 4096)
            except BlockingIOError:
                continue
            except OSError:
                os.close(fd)
                fd = attach(port)  # re-enumerated (the chip restarted)
                continue
            if not data:
                # Port went away; attach again without touching the lines.
                os.close(fd)
                fd = attach(port)
                continue
            out.write(data)
            out.flush()
            if log:
                log.write(data)
                log.flush()
    except KeyboardInterrupt:
        pass
    finally:
        os.close(fd)
        if log:
            log.close()
        lock.release()


if __name__ == "__main__":
    main()
