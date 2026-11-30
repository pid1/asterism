#!/usr/bin/env python3
"""Serial console for ESP32-S3 boards on the native USB Serial/JTAG port.

Opening the port with DTR and RTS deasserted restarts the chip into a normal
boot, so the output always starts with the boot log. (`espflash monitor` leaves
DTR asserted on macOS, which restarts the ESP32-S3 into its ROM download mode
instead.)

    monitor.py [--port PORT] [--seconds N] [--log FILE]

The port defaults to $ESPFLASH_PORT, else the only Espressif USB device
(VID 0x303a). Ctrl+C quits.
"""

import argparse
import os
import sys
import time

import serial
from serial.tools import list_ports

ESPRESSIF_VID = 0x303A


def find_port() -> str:
    if os.environ.get("ESPFLASH_PORT"):
        return os.environ["ESPFLASH_PORT"]
    ports = [p.device for p in list_ports.comports() if p.vid == ESPRESSIF_VID]
    # macOS lists each device twice (cu.* and tty.*); prefer cu.*.
    cu = [p for p in ports if "/cu." in p] or ports
    if len(cu) != 1:
        sys.exit(f"monitor: found {len(cu)} Espressif ports {cu}; pass --port")
    return cu[0]


def open_port(port: str, wait: float = 10.0) -> serial.Serial:
    deadline = time.monotonic() + wait
    while True:
        s = serial.Serial(baudrate=115200, timeout=0.2)
        s.dtr = False  # GPIO0 high: boot from flash
        s.rts = False  # EN high: run
        s.port = port
        try:
            s.open()
            return s
        except serial.SerialException:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.1)  # the port comes and goes while the chip resets


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--port")
    ap.add_argument("--seconds", type=float, help="stop after this long")
    ap.add_argument("--log", help="also write the output to this file")
    args = ap.parse_args()

    port = args.port or find_port()
    print(f"monitor: {port} (Ctrl+C quits)", file=sys.stderr)
    s = open_port(port)
    log = open(args.log, "wb") if args.log else None
    end = time.monotonic() + args.seconds if args.seconds else None
    out = sys.stdout.buffer
    try:
        while end is None or time.monotonic() < end:
            try:
                data = s.read(4096)
            except serial.SerialException:
                s.close()
                s = open_port(port)  # re-enumerated after a reset
                continue
            if data:
                out.write(data)
                out.flush()
                if log:
                    log.write(data)
                    log.flush()
    except KeyboardInterrupt:
        pass
    finally:
        s.close()
        if log:
            log.close()


if __name__ == "__main__":
    main()
