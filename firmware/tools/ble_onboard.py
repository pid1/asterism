#!/usr/bin/env python3
"""Reference client for Asterism's Bluetooth LE onboarding profile
(docs/ble-onboarding.md), for testing boards and as an example for client
authors. Uses bleak (`pip install -r firmware/tools/requirements-ble.txt`).

Settings come from a secrets file in the `firmware/secrets.toml` format
(--secrets, default firmware/secrets.toml if it exists) and, for the
required ones that are missing, from prompts (passphrase and passwords
hidden). Values are never taken from the command line and never printed.

Pairing is done by the operating system when the board asks for it: type
the passkey the board shows into the system dialog (macOS, Windows), or
run `bluetoothctl` with an agent in another terminal on Linux. Have the
board's screen in view before you connect: there are about 25 seconds to
type the passkey. On macOS run this from a terminal app that has Bluetooth
permission (macOS needs the app's Bluetooth usage description). On a board
without a display, press its button when this tool says so.

Usage:
  ble_onboard.py scan                     boards advertising the service
  ble_onboard.py info   [--address A]     version, board, pairing method
  ble_onboard.py status [--address A]     session, Wi-Fi, registration
  ble_onboard.py setup  [--address A] [--secrets PATH]
                        write the settings, apply, then reconnect after the
                        board restarts and report Wi-Fi and registration
  ble_onboard.py close  [--address A]     end the window (Bluetooth off)

  --fake CMD   talk to a fake peripheral process (`cargo run -p
               asterism-ble-onboard --example fake-peripheral`) instead of
               a board, for tests
"""

from __future__ import annotations

import argparse
import asyncio
import getpass
import importlib.util
import ipaddress
import shlex
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEFAULT_SECRETS = HERE.parent / "secrets.toml"

PROFILE_VERSION = 1


def _uuid(short: int) -> str:
    return f"4937{short:04x}-a708-4ebb-a954-3b93f46381c4"


SERVICE = _uuid(1)
INFO = _uuid(2)
SETTING = _uuid(3)
CONTROL = _uuid(4)
STATUS = _uuid(5)

# secrets.toml key -> field id (crates/asterism-ble-onboard/src/field.rs).
FIELDS = {
    "wifi_ssid": 0x01,
    "wifi_pass": 0x02,
    "node_number": 0x03,
    "node_password": 0x04,
    "iax_port": 0x05,
    "callsign": 0x06,
    "web_admin_password": 0x07,
    "link_allowlist": 0x10,
    "nodes": 0x11,
    "dns_domain": 0x12,
    "allow_same_nat": 0x13,
    "status_led_gpio": 0x20,
    "button_gpio": 0x21,
    "ble_boot_window": 0x22,
}
FIELD_NAMES = {v: k for k, v in FIELDS.items()}
SECRET = {"wifi_pass", "node_password", "web_admin_password"}
OP_SET, OP_APPEND, OP_CLEAR = 0, 1, 2
CMD_APPLY, CMD_DISCARD, CMD_CLOSE = 1, 2, 3
# A Setting write's value bytes per write: fits a 185-byte ATT MTU with the
# two-byte header; longer values continue with appends.
CHUNK = 180

CODES = {
    1: "missing",
    2: "too long",
    3: "bad length",
    4: "bad format",
    5: "out of range",
    6: "needs its partner key",
    7: "reserved name",
    8: "more than one line",
    9: "not on this board",
    10: "required",
    11: "unknown field",
    12: "conflict",
    13: "storage failed",
    14: "malformed",
    15: "nothing to apply",
    16: "not allowed on this link (press the board's button, or pair with the passkey)",
    17: "busy (restarting)",
}
SESSION = {0: "waiting for a button press on the board", 1: "ready", 2: "applying", 3: "applied, restarting"}
WIFI = {0: "not configured", 1: "joining", 2: "connected", 3: "failed"}
REGISTRATION = {0: "off (no node password)", 1: "pending", 2: "registered", 3: "failed"}
# ESP-IDF wifi_err_reason_t values a person can act on.
WIFI_REASONS = {
    2: "authentication expired",
    15: "4-way handshake timeout (wrong passphrase?)",
    201: "no access point with that name",
    202: "authentication failed (wrong passphrase?)",
    204: "handshake timeout (wrong passphrase?)",
}


class ClientError(Exception):
    pass


# --- Encodings ---------------------------------------------------------------


def tlv(data: bytes) -> list[tuple[int, bytes]]:
    """TLV records; unknown tags are kept for the caller to ignore, a record
    cut short (by the MTU) ends the list."""
    out, i = [], 0
    while i + 2 <= len(data):
        tag, n = data[i], data[i + 1]
        if i + 2 + n > len(data):
            break
        out.append((tag, data[i + 2:i + 2 + n]))
        i += 2 + n
    return out


def setting_writes(key: str, value: str) -> list[bytes]:
    """The Setting writes for one value: a set, then appends."""
    fid = FIELDS[key]
    raw = value.encode()
    chunks = [raw[i:i + CHUNK] for i in range(0, len(raw), CHUNK)] or [b""]
    return [bytes([fid, OP_SET if i == 0 else OP_APPEND]) + c for i, c in enumerate(chunks)]


def decode_info(data: bytes) -> dict:
    info: dict = {}
    for tag, v in tlv(data):
        if tag == 0x01 and v:
            info["version"] = v[0]
        elif tag == 0x02:
            info["firmware"] = v.decode(errors="replace")
        elif tag == 0x03:
            info["board"] = v.decode(errors="replace")
        elif tag == 0x04 and v:
            info["pairing"] = {1: "passkey", 2: "button"}.get(v[0], f"unknown ({v[0]})")
        elif tag == 0x05 and v:
            info["provisioned"] = bool(v[0])
        elif tag == 0x06:
            info["fields"] = [FIELD_NAMES.get(b, f"field {b:#04x}") for b in v]
    return info


def _addr(v: bytes) -> str:
    return str(ipaddress.ip_address(v)) if len(v) in (4, 16) else "?"


def decode_status(data: bytes) -> dict:
    st: dict = {}
    for tag, v in tlv(data):
        if tag == 0x10 and v:
            st["session"] = SESSION.get(v[0], f"unknown ({v[0]})")
        elif tag == 0x11 and len(v) >= 2:
            st["error"] = (CODES.get(v[0], f"code {v[0]}"), FIELD_NAMES.get(v[1]))
        elif tag == 0x12:
            st["error_text"] = v.decode(errors="replace")
        elif tag == 0x13:
            st["staged"] = [FIELD_NAMES.get(b, f"{b:#04x}") for b in v]
        elif tag == 0x14:
            st["configured"] = [FIELD_NAMES.get(b, f"{b:#04x}") for b in v]
        elif tag == 0x15 and len(v) == 2:
            s = int.from_bytes(v, "little")
            st["window"] = "until set up" if s == 0xFFFF else f"{s} s left"
        elif tag == 0x20 and v:
            st["wifi"] = WIFI.get(v[0], f"unknown ({v[0]})")
        elif tag == 0x21 and len(v) == 2:
            r = int.from_bytes(v, "little")
            st["wifi_reason"] = f"{r}: {WIFI_REASONS.get(r, 'see ESP-IDF wifi_err_reason_t')}"
        elif tag == 0x22:
            st["address"] = _addr(v)
        elif tag == 0x30 and v:
            st["registration"] = REGISTRATION.get(v[0], f"unknown ({v[0]})")
        elif tag == 0x31 and v:
            st["registration_failure"] = {1: "server unreachable", 2: "refused by the server"}.get(v[0], "?")
        elif tag == 0x32:
            st["public_address"] = _addr(v)
        elif tag == 0x33 and len(v) == 2:
            st["public_port"] = int.from_bytes(v, "little")
    return st


def describe_att_error(code: int) -> str:
    if code == 0x05:
        return "insufficient authentication (pairing did not complete)"
    if 0x80 <= code <= 0x9F:
        return CODES.get(code - 0x80, f"application error {code:#04x}")
    return f"ATT error {code:#04x}"


# --- Transports ---------------------------------------------------------------


class AttError(Exception):
    def __init__(self, code: int):
        super().__init__(describe_att_error(code))
        self.code = code


class FakeTransport:
    """The fake peripheral example over a pipe (see its docs)."""

    NAMES = {INFO: "info", STATUS: "status", SETTING: "setting", CONTROL: "control"}

    def __init__(self, cmd: str):
        self.proc = subprocess.Popen(
            shlex.split(cmd), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        self.mtu = 185

    def _cmd(self, line: str) -> str:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()
        reply = self.proc.stdout.readline().strip()
        if reply.startswith("err "):
            raise AttError(int(reply[4:], 16))
        if not reply.startswith("ok"):
            raise ClientError(f"fake peripheral: {reply!r}")
        return reply[3:]

    async def connect(self, _address: str | None) -> None:
        self._cmd("connect")

    async def disconnect(self) -> None:
        self._cmd("disconnect")

    async def read(self, uuid: str) -> bytes:
        return bytes.fromhex(self._cmd(f"read {self.NAMES[uuid]}"))

    async def write(self, uuid: str, data: bytes) -> None:
        self._cmd(f"write {self.NAMES[uuid]} {data.hex()}")

    def press(self, kind: str) -> None:
        self._cmd(f"press {kind}")

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


class BleakTransport:
    def __init__(self):
        try:
            import bleak  # noqa: F401
        except ImportError as e:
            raise ClientError(
                "bleak is not installed: pip install -r firmware/tools/requirements-ble.txt"
            ) from e
        self.client = None
        self.mtu = 23

    async def find(self, address: str | None, timeout: float = 15.0) -> str:
        from bleak import BleakScanner

        if address:
            return address
        found = await BleakScanner.discover(timeout=timeout, service_uuids=[SERVICE])
        if not found:
            raise ClientError("no board advertising the Asterism onboarding service")
        if len(found) > 1:
            names = ", ".join(f"{d.name or '?'} ({d.address})" for d in found)
            raise ClientError(f"more than one board found ({names}); pick one with --address")
        return found[0].address

    async def connect(self, address: str | None) -> None:
        from bleak import BleakClient

        addr = await self.find(address)
        self.client = BleakClient(addr)
        await self.client.connect()
        self.mtu = getattr(self.client, "mtu_size", 23) or 23
        try:
            # Linux and Windows pair on request; macOS pairs on the first
            # protected read and ignores this.
            await self.client.pair()
        except Exception:
            pass

    async def disconnect(self) -> None:
        if self.client:
            await self.client.disconnect()

    async def read(self, uuid: str) -> bytes:
        return bytes(await self.client.read_gatt_char(uuid))

    async def write(self, uuid: str, data: bytes) -> None:
        from bleak.exc import BleakError

        try:
            await self.client.write_gatt_char(uuid, data, response=True)
        except BleakError as e:
            code = _att_code(str(e))
            if code is not None:
                raise AttError(code) from None
            raise

    def close(self) -> None:
        pass


def _att_code(msg: str) -> int | None:
    """The ATT error code in a bleak error message, if it has one."""
    import re

    m = re.search(r"(?:0x|code[ =:]*)([0-9a-fA-F]{2})\b", msg)
    return int(m.group(1), 16) if m else None


# --- Settings -------------------------------------------------------------------


def load_provision():
    spec = importlib.util.spec_from_file_location("asterism_provision", HERE / "provision.py")
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


REQUIRED = [
    ("wifi_ssid", "Wi-Fi network name (SSID)", False),
    ("wifi_pass", "Wi-Fi passphrase (empty for an open network)", True),
    ("node_number", "AllStarLink node number", False),
]


def collect_settings(secrets: Path | None, provisioned: bool, ask=getpass.getpass, ask_plain=input) -> dict[str, str]:
    values: dict[str, str] = {}
    if secrets and secrets.exists():
        values = load_provision().parse_secrets(secrets.read_text())
        values = {k: v for k, v in values.items() if k in FIELDS}
    if not provisioned:
        for key, prompt, hidden in REQUIRED:
            if key not in values:
                values[key] = (ask if hidden else ask_plain)(f"{prompt}: ")
        if "node_password" not in values:
            pw = ask("Node password (empty: run unregistered, LAN only): ")
            if pw:
                values["node_password"] = pw
    return values


# --- Commands -------------------------------------------------------------------


def print_status(st: dict) -> None:
    for k in ("session", "window", "staged", "configured", "wifi", "wifi_reason", "address",
              "registration", "registration_failure", "public_address", "public_port"):
        if k in st:
            v = st[k]
            print(f"  {k.replace('_', ' ')}: {(', '.join(v) or 'none') if isinstance(v, list) else v}")
    if "error" in st:
        code, field = st["error"]
        print(f"  last error: {st.get('error_text') or code}" + (f" ({field})" if field else ""))


async def read_info(t) -> dict:
    info = decode_info(await t.read(INFO))
    if info.get("version") != PROFILE_VERSION:
        raise ClientError(
            f"the board speaks profile version {info.get('version')}; this client knows {PROFILE_VERSION}. Update the client."
        )
    return info


PAIRING_TIMEOUT = 60.0


async def read_status_pairing(t, timeout: float = PAIRING_TIMEOUT) -> dict:
    """Reads Status, which pairs first if the link is not paired yet. The
    operating system asks for the passkey during that read; one attempt can
    time out (or fail) before a person has typed it, so retry until
    `timeout` with a clear message."""
    loop = asyncio.get_running_loop()
    end = loop.time() + timeout
    told = False
    while True:
        left = end - loop.time()
        try:
            return decode_status(await asyncio.wait_for(t.read(STATUS), timeout=max(left, 1.0)))
        except Exception as e:  # noqa: BLE001 - timeouts and backend errors vary by OS
            if isinstance(e, ClientError):
                raise
            if loop.time() >= end:
                raise ClientError(
                    f"pairing did not complete within {int(timeout)} s: type the six digits shown on the "
                    "board's screen into the system's pairing dialog (on a board without a display, press "
                    "its button), then run this again"
                ) from None
            if not told:
                print(
                    "Pairing: type the six digits shown on the board's screen into the system dialog "
                    "(it can take a few seconds to appear)."
                )
                told = True
            await asyncio.sleep(1)


async def wait_admitted(t, press=None, timeout: float = 120.0) -> dict:
    """Waits until the session is ready (a button press on boards without a
    display)."""
    told = False
    loop = asyncio.get_running_loop()
    end = loop.time() + timeout
    while True:
        st = await read_status_pairing(t)
        if st.get("session") == SESSION[1]:
            return st
        if st.get("session") == SESSION[0] and not told:
            print("Press the button on the board once to allow this connection.")
            told = True
            if press:
                press("short")
        if loop.time() > end:
            raise ClientError("timed out waiting for the board to admit this client")
        await asyncio.sleep(1)


async def setup(t, address: str | None, values: dict[str, str], press=None, reconnect_wait: float = 1.0) -> dict:
    await t.connect(address)
    info = await read_info(t)
    print(f"Board: {info.get('board')}, firmware {info.get('firmware')}, pairing by {info.get('pairing')}")
    await wait_admitted(t, press)
    supported = set(info.get("fields", []))
    for key, value in values.items():
        if key not in supported:
            print(f"  skipping {key}: this board does not take it")
            continue
        try:
            for w in setting_writes(key, value):
                await t.write(SETTING, w)
        except AttError as e:
            raise ClientError(f"{key}: {e}") from None
        print(f"  sent {key}" + (" (hidden)" if key in SECRET else ""))
    try:
        await t.write(CONTROL, bytes([CMD_APPLY]))
    except AttError as e:
        st = decode_status(await t.read(STATUS))
        detail = st.get("error_text") or str(e)
        raise ClientError(f"apply refused: {detail}") from None
    print("Applied; the board restarts with the new settings.")
    try:
        await t.disconnect()
    except Exception:
        pass
    # Reconnect after the restart and wait for the results.
    loop = asyncio.get_running_loop()
    end = loop.time() + 120
    last: dict = {}
    while loop.time() < end:
        await asyncio.sleep(reconnect_wait)
        try:
            await t.connect(address)
            await wait_admitted(t, press)
            break
        except (ClientError, AttError, OSError):
            continue
    else:
        raise ClientError("could not reconnect after the restart; check the board's screen or serial log")
    while loop.time() < end:
        last = decode_status(await t.read(STATUS))
        wifi, reg = last.get("wifi"), last.get("registration")
        if wifi == WIFI[3] or (wifi == WIFI[2] and reg not in (REGISTRATION[1], None)):
            break
        await asyncio.sleep(2)
    print("Result:")
    print_status(last)
    return last


async def run(args) -> int:
    if args.cmd == "scan":
        BleakTransport()  # checks that bleak is installed
        from bleak import BleakScanner

        for d in await BleakScanner.discover(timeout=10, service_uuids=[SERVICE]):
            print(f"{d.address}  {d.name or '?'}")
        return 0
    t = FakeTransport(args.fake) if args.fake else BleakTransport()
    press = t.press if args.fake else None
    try:
        if args.cmd == "info":
            await t.connect(args.address)
            for k, v in (await read_info(t)).items():
                print(f"  {k}: {', '.join(v) if isinstance(v, list) else v}")
        elif args.cmd == "status":
            await t.connect(args.address)
            await read_info(t)
            print_status(await read_status_pairing(t))
        elif args.cmd == "close":
            await t.connect(args.address)
            await t.write(CONTROL, bytes([CMD_CLOSE]))
            print("Window closed.")
        elif args.cmd == "setup":
            secrets = args.secrets or (DEFAULT_SECRETS if DEFAULT_SECRETS.exists() else None)
            await t.connect(args.address)
            info = await read_info(t)
            await t.disconnect()
            values = collect_settings(secrets, info.get("provisioned", False))
            if not values:
                raise ClientError("nothing to send (no secrets file and the board is already set up)")
            last = await setup(t, args.address, values, press, reconnect_wait=0 if args.fake else 3)
            return 0 if last.get("wifi") == WIFI[2] else 1
        return 0
    except ClientError as e:
        print(f"ble_onboard: {e}", file=sys.stderr)
        return 1
    finally:
        t.close()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("cmd", choices=["scan", "info", "status", "setup", "close"])
    ap.add_argument("--address", help="the board's Bluetooth address (or macOS UUID); default: the only one found")
    ap.add_argument("--secrets", type=Path, help="settings file (default firmware/secrets.toml)")
    ap.add_argument("--fake", help=argparse.SUPPRESS)
    args = ap.parse_args()
    try:
        return asyncio.run(run(args))
    except (KeyboardInterrupt, EOFError):
        print("\nble_onboard: cancelled", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
