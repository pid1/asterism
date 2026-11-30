#!/usr/bin/env python3
"""Writes an Asterism board's configuration into its `nvs` flash partition.

The firmware image holds no credentials. At boot it reads Wi-Fi, node number,
node password and test settings from NVS (namespace `asterism`); this tool
puts them there:

1. reads `firmware/secrets.toml` (or --secrets PATH): `key = "value"` or
   `key=value` lines, `#` comments;
2. asks on the terminal for any required value that is missing (passphrase
   and node password hidden), and offers to save the answers to the secrets
   file (mode 600);
3. builds an NVS partition image with ESP-IDF's NVS partition generator
   (the `esp_idf_nvs_partition_gen` package: from the Python running this
   script if it has it, as after `pip install -r
   firmware/tools/requirements-provision.txt`, else from the Python
   environment that embuild installs with ESP-IDF in firmware/.embuild);
4. writes it at the `nvs` offset from firmware/partitions.csv with
   `espflash write-bin` or, without espflash, `esptool write-flash`,
   leaving the app alone.

Steps 3 and 4 need no Rust toolchain and no firmware build, so a release
image can be provisioned from a source checkout with only Python and the
pinned packages in requirements-provision.txt (see docs/installation.md).

The CSV and image (which contain the secrets) live in a private temporary
directory that is removed on exit, including on errors and Ctrl+C. Secret
values are never printed.

NVS is NOT encrypted yet: anyone with the board can read these values back.

Usage:
  provision.py [--secrets PATH] [--port PORT] [--flasher auto|espflash|esptool]
               [--check] [--no-flash --out FILE]

  --check     only check that the values are available (or that a terminal
              is there to ask for them); used by `flash` before building
  --no-flash  build the image only; with --out FILE keep it (it contains
              secrets: delete it yourself)
"""

from __future__ import annotations

import argparse
import csv
import getpass
import glob
import importlib.util
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parent.parent
DEFAULT_SECRETS = FIRMWARE / "secrets.toml"
PARTITIONS = FIRMWARE / "partitions.csv"
NAMESPACE = "asterism"
DEFAULT_IAX_PORT = 4569

# secrets.toml key -> (NVS key, NVS type, secret?). NVS keys are at most 15
# characters, hence the shorter names for the test client.
KEYS: dict[str, tuple[str, str, bool]] = {
    "wifi_ssid": ("wifi_ssid", "string", False),
    "wifi_pass": ("wifi_pass", "string", True),
    "node_number": ("node_number", "string", False),
    "node_password": ("node_password", "string", True),
    "iax_port": ("iax_port", "u16", False),
    "callsign": ("callsign", "string", False),
    "test_client_user": ("test_user", "string", False),
    "test_client_secret": ("test_secret", "string", True),
    "test_may_command": ("test_may_cmd", "u8", False),
    "link_allowlist": ("link_allow", "string", False),
    "echo_test": ("echo_test", "u8", False),
    "status_led_gpio": ("status_led_gpio", "u8", False),
    "nodes": ("nodes", "string", False),
    "dns_domain": ("dns_domain", "string", False),
    "allow_same_nat": ("same_nat", "u8", False),
}
# u8 keys written as 1 or 0 from true/false.
BOOL_KEYS = ("echo_test", "test_may_command", "allow_same_nat")
# Most entries in `nodes` (MAX_NODE_TABLE in the firmware's config.rs).
MAX_NODE_TABLE = 16

# GPIOs the generic ESP32-S3 build accepts for `status_led_gpio` (see
# firmware/asterism-esp32s3-generic/src/board.rs).
LED_GPIOS = {1, 2, *range(4, 19), 21, *range(38, 43), 47, 48}

# Asked for when missing: (key, prompt, hidden, default).
REQUIRED = [
    ("wifi_ssid", "Wi-Fi network name (SSID)", False, None),
    ("wifi_pass", "Wi-Fi passphrase (empty for an open network)", True, None),
    ("node_number", "AllStarLink node number", False, None),
    ("iax_port", "IAX2 UDP port", False, str(DEFAULT_IAX_PORT)),
]
# Asked for on a terminal when missing, but may be left empty.
OPTIONAL_ASKED = [
    ("node_password", "Node password (empty: run unregistered, LAN only)", True),
]


class ProvisionError(Exception):
    pass


def unquote(v: str) -> str:
    for q in ('"', "'"):
        if v.startswith(q):
            end = v.rfind(q)
            if end > 0:
                inner = v[1:end]
                if q == '"':
                    return inner.replace('\\"', '"').replace("\\\\", "\\")
                return inner
    return v


def parse_secrets(text: str) -> dict[str, str]:
    """`key = "value"`, `key=value`, quotes optional; `#` comment lines and
    `[section]` lines ignored. A bare value is taken verbatim (a `#` inside it
    is part of it, as passphrases may contain one)."""
    out: dict[str, str] = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#") or line.startswith("["):
            continue
        if "=" not in line:
            continue
        k, v = line.split("=", 1)
        out[k.strip()] = unquote(v.strip())
    return out


def quote(v: str) -> str:
    return '"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"'


def truthy(v: str) -> bool:
    return v.strip().lower() in ("1", "true", "yes", "on")


def split_list(v: str) -> list[str]:
    return [e for e in v.replace(",", " ").split() if e]


def parse_ip_port(addr: str) -> tuple[str, int] | None:
    """`ip`, `ip:port`, `[v6]:port` or a bare IPv6 address; port 4569 by
    default, 1 to 65535. Host names are refused (the board does not resolve
    them). Same rules as asterism_core::lookup::parse_ip_port."""
    import ipaddress

    host, port = addr, str(DEFAULT_IAX_PORT)
    if addr.startswith("["):
        end = addr.find("]")
        if end < 0 or addr[end + 1:end + 2] != ":":
            return None
        host, port = addr[1:end], addr[end + 2:]
    elif addr.count(":") == 1:
        host, port = addr.split(":")
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        return None
    if addr.startswith("[") and ip.version != 6:
        return None
    if not (port.isascii() and port.isdigit() and 1 <= int(port) <= 65535):
        return None
    return str(ip), int(port)


def node_table_problem(v: str) -> str | None:
    """Why a `nodes` value is unusable (positions only, never addresses)."""
    seen: set[str] = set()
    entries = split_list(v)
    if len(entries) > MAX_NODE_TABLE:
        return f"nodes has more than {MAX_NODE_TABLE} entries"
    for i, e in enumerate(entries, 1):
        node, sep, addr = e.partition("=")
        if not sep:
            return f"nodes entry {i} is not node=address"
        if not (node.isascii() and node.isdigit() and 1 <= len(node) <= 10):
            return f"nodes entry {i}: not a node number"
        if parse_ip_port(addr) is None:
            return f"nodes entry {i}: not an IP address with an optional port (no host names)"
        if node in seen:
            return f"nodes entry {i}: node listed twice"
        seen.add(node)
    return None


def valid_domain(d: str) -> bool:
    """Same rules as asterism_plugin_lookup_asl_dns::valid_domain."""
    import re

    d = d[:-1] if d.endswith(".") else d
    if not d or len(d) > 253 or "." not in d:
        return False
    return all(re.fullmatch(r"[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?", label) for label in d.split("."))


def validate(values: dict[str, str]) -> list[str]:
    """Problems, by key name only (never values)."""
    errs = []
    ssid = values.get("wifi_ssid", "")
    if not ssid:
        errs.append("wifi_ssid is missing")
    elif len(ssid.encode()) > 32:
        errs.append("wifi_ssid is longer than 32 bytes")
    if "wifi_pass" not in values:
        errs.append("wifi_pass is missing (set it to \"\" for an open network)")
    else:
        n = len(values["wifi_pass"].encode())
        if n and not 8 <= n <= 64:
            errs.append("wifi_pass must be empty or 8 to 64 bytes")
    node = values.get("node_number", "")
    if not (node.isascii() and node.isdigit() and 1 <= len(node) <= 10):
        errs.append("node_number is missing or not 1 to 10 digits")
    port = values.get("iax_port", str(DEFAULT_IAX_PORT))
    if not (port.isdigit() and 1 <= int(port) <= 65535):
        errs.append("iax_port must be 1 to 65535")
    if ("test_client_user" in values) != ("test_client_secret" in values):
        errs.append("test_client_user and test_client_secret go together")
    if values.get("test_client_user") in ("radio", "allstar-public"):
        errs.append("test_client_user must not be radio or allstar-public")
    if "nodes" in values:
        problem = node_table_problem(values["nodes"])
        if problem:
            errs.append(problem)
    if "dns_domain" in values and not valid_domain(values["dns_domain"]):
        errs.append("dns_domain is not a DNS name")
    if "link_allowlist" in values:
        nodes = split_list(values["link_allowlist"])
        if not nodes or not all(n.isascii() and n.isdigit() and 1 <= len(n) <= 10 for n in nodes):
            errs.append("link_allowlist must be comma-separated node numbers")
    if "status_led_gpio" in values:
        g = values["status_led_gpio"].strip()
        if not (g.isascii() and g.isdigit() and int(g) in LED_GPIOS):
            errs.append("status_led_gpio must be one of " + ",".join(map(str, sorted(LED_GPIOS))))
    for k in BOOL_KEYS:
        if k in values and values[k].strip().lower() not in ("1", "0", "true", "false", "yes", "no", "on", "off"):
            errs.append(f"{k} must be true or false")
    for k, v in values.items():
        if KEYS.get(k, ("", "string", False))[1] == "string" and len(v.encode()) > 1000:
            errs.append(f"{k} is too long")
        if "\n" in v or "\r" in v:
            errs.append(f"{k} must be a single line")
    return errs


def missing_required(values: dict[str, str]) -> list[str]:
    return [k for k, *_ in REQUIRED if k not in values and k != "iax_port"]


def interactive() -> bool:
    return sys.stdin.isatty() and sys.stdout.isatty()


def ask(prompt: str, hidden: bool, default: str | None) -> str:
    suffix = f" [{default}]" if default is not None else ""
    if hidden:
        v = getpass.getpass(f"{prompt}{suffix}: ")
    else:
        v = input(f"{prompt}{suffix}: ").strip()
    return v if v or default is None else default


def save_answers(path: Path, answers: dict[str, str]) -> None:
    existed = path.exists()
    needs_newline = existed and path.stat().st_size > 0 and not path.read_bytes().endswith(b"\n")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    with os.fdopen(fd, "a") as f:
        if not existed:
            f.write("# Asterism device secrets (gitignored). See secrets.toml.example.\n")
        elif needs_newline:
            f.write("\n")
        for k, v in answers.items():
            f.write(f"{k} = {quote(v)}\n")
    os.chmod(path, stat.S_IRUSR | stat.S_IWUSR)


def collect(secrets: Path | None, allow_prompt: bool) -> dict[str, str]:
    values: dict[str, str] = {}
    if secrets and secrets.exists():
        mode = secrets.stat().st_mode & 0o777
        if mode & 0o077:
            print(f"warning: {secrets} is readable by others (mode {mode:o}); chmod 600 it")
        values = parse_secrets(secrets.read_text())
        unknown = sorted(k for k in values if k not in KEYS and k not in ("wifi_ssid",))
        for k in unknown:
            print(f"warning: ignoring unknown key {k!r} in {secrets.name}")
        values = {k: v for k, v in values.items() if k in KEYS}

    need = [r for r in REQUIRED if r[0] not in values]
    optional = [o for o in OPTIONAL_ASKED if o[0] not in values]
    if need and not (allow_prompt and interactive()):
        names = ", ".join(missing_required(values))
        if not missing_required(values):
            values.setdefault("iax_port", str(DEFAULT_IAX_PORT))
            need = []
        else:
            raise ProvisionError(
                f"missing {names} in {secrets or 'the secrets file'} and no terminal to ask on. "
                f"Add them to the file (see firmware/secrets.toml.example) or run `provision` in a terminal."
            )
    answers: dict[str, str] = {}
    if need and allow_prompt and interactive():
        print("Some settings are missing; enter them now (hidden input shows nothing).")
        for k, prompt, hidden, default in need:
            answers[k] = ask(prompt, hidden, default)
        for k, prompt, hidden in optional:
            v = ask(prompt, hidden, None)
            if v:
                answers[k] = v
        values.update(answers)
        errs = validate(values)
        if errs:
            raise ProvisionError("; ".join(errs))
        target = secrets or DEFAULT_SECRETS
        if ask(f"Save these answers to {target} (mode 600)? [Y/n]", False, "y").lower().startswith("y"):
            save_answers(target, answers)
            print(f"saved {', '.join(answers)} to {target}")
    errs = validate(values)
    if errs:
        raise ProvisionError("; ".join(errs))
    values.setdefault("iax_port", str(DEFAULT_IAX_PORT))
    return values


def nvs_offset_and_size() -> tuple[int, int]:
    """The `nvs` partition's offset and size, computed from partitions.csv the
    way ESP-IDF's gen_esp32part does for empty offsets (table at 0x8000, first
    partition at 0x9000; data aligned to 4 KiB, apps to 64 KiB)."""

    def num(s: str) -> int:
        s = s.strip().upper()
        mult = 1
        if s.endswith("K"):
            mult, s = 1024, s[:-1]
        elif s.endswith("M"):
            mult, s = 1024 * 1024, s[:-1]
        return int(s, 0) * mult

    offset = 0x9000
    for line in PARTITIONS.read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        cols = [c.strip() for c in line.split(",")]
        name, ptype, _sub, off, size = cols[:5]
        align = 0x10000 if ptype == "app" else 0x1000
        if off:
            offset = num(off)
        elif offset % align:
            offset += align - offset % align
        if name == "nvs":
            return offset, num(size)
        offset += num(size)
    raise ProvisionError("no `nvs` partition in partitions.csv")


def nvs_python() -> str:
    """A Python that can import ESP-IDF's NVS partition generator: this one
    (pip-installed from requirements-provision.txt), else embuild's."""
    if importlib.util.find_spec("esp_idf_nvs_partition_gen") is not None:
        return sys.executable
    envs = sorted(glob.glob(str(FIRMWARE / ".embuild/espressif/python_env/idf*_env/bin/python")))
    for py in envs:
        ok = subprocess.run(
            [py, "-c", "import esp_idf_nvs_partition_gen"],
            capture_output=True,
        ).returncode == 0
        if ok:
            return py
    raise ProvisionError(
        "ESP-IDF's NVS partition generator was not found. Either install the pinned "
        "tools (`pip install -r firmware/tools/requirements-provision.txt`) and run this "
        "script with that Python, or run `build-firmware` once (embuild installs ESP-IDF "
        "and its Python tools in firmware/.embuild)."
    )


def build_image(values: dict[str, str], workdir: Path, size: int) -> Path:
    csv_path = workdir / "nvs.csv"
    bin_path = workdir / "nvs.bin"
    fd = os.open(csv_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", newline="") as f:
        w = csv.writer(f, quoting=csv.QUOTE_MINIMAL)
        w.writerow(["key", "type", "encoding", "value"])
        w.writerow([NAMESPACE, "namespace", "", ""])
        for k, (nvs_key, enc, _secret) in KEYS.items():
            if k not in values:
                continue
            v = values[k]
            if k in BOOL_KEYS:
                v = "1" if truthy(v) else "0"
            elif k in ("link_allowlist", "nodes"):
                v = ",".join(split_list(v))
            elif k == "status_led_gpio":
                v = str(int(v))
            w.writerow([nvs_key, "data", enc, v])
    r = subprocess.run(
        [nvs_python(), "-m", "esp_idf_nvs_partition_gen", "generate", str(csv_path), str(bin_path), hex(size)],
        capture_output=True,
        text=True,
    )
    if r.returncode != 0 or not bin_path.exists():
        # The generator's messages name keys, not values; show only its last
        # line to be safe.
        last = (r.stdout + r.stderr).strip().splitlines()[-1:] or ["(no output)"]
        raise ProvisionError(f"NVS image generation failed: {last[0]}")
    return bin_path


def pick_flasher(choice: str) -> str:
    """espflash if it is on PATH, else esptool if this Python has it."""
    has_espflash = shutil.which("espflash") is not None
    has_esptool = importlib.util.find_spec("esptool") is not None
    if choice == "espflash" and not has_espflash:
        raise ProvisionError("espflash is not on PATH")
    if choice == "esptool" and not has_esptool:
        raise ProvisionError("esptool is not installed for this Python (see requirements-provision.txt)")
    if choice != "auto":
        return choice
    if has_espflash:
        return "espflash"
    if has_esptool:
        return "esptool"
    raise ProvisionError(
        "neither espflash (on PATH) nor esptool (for this Python) was found; "
        "`pip install -r firmware/tools/requirements-provision.txt` installs esptool"
    )


def flash_image(image: Path, offset: int, port: str | None, flasher: str) -> None:
    if flasher == "esptool":
        cmd = [sys.executable, "-m", "esptool", "--chip", "esp32s3"]
        if port:
            cmd += ["--port", port]
        cmd += ["write-flash", hex(offset), str(image)]
    else:
        cmd = ["espflash", "write-bin", "--non-interactive"]
        if port:
            cmd += ["--port", port]
        cmd += [hex(offset), str(image)]
    r = subprocess.run(cmd)
    if r.returncode != 0:
        raise ProvisionError(f"{flasher} failed to write the NVS image (exit {r.returncode})")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--secrets", type=Path, default=None, help="secrets file (default firmware/secrets.toml)")
    ap.add_argument("--port", default=os.environ.get("ESPFLASH_PORT"), help="serial port (default: ESPFLASH_PORT or espflash's choice)")
    ap.add_argument(
        "--flasher",
        choices=["auto", "espflash", "esptool"],
        default="auto",
        help="tool that writes the image (default: espflash if on PATH, else esptool)",
    )
    ap.add_argument("--check", action="store_true", help="only check that values are available or can be asked for")
    ap.add_argument("--no-flash", action="store_true", help="build the image but do not flash it")
    ap.add_argument("--out", type=Path, help="with --no-flash: keep the image here (it contains secrets)")
    args = ap.parse_args()
    # Keep our lines in order with espflash's output.
    sys.stdout.reconfigure(line_buffering=True)
    secrets = args.secrets or (DEFAULT_SECRETS if DEFAULT_SECRETS.exists() else None)

    # SIGTERM/SIGHUP unwind like Ctrl+C so the temporary directory goes.
    def _stop(signum, _frame):
        raise SystemExit(128 + signum)

    for s in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, _stop)

    try:
        if args.check:
            if secrets and secrets.exists():
                values = parse_secrets(secrets.read_text())
            else:
                values = {}
            if missing_required(values) and not interactive():
                raise ProvisionError(
                    f"missing {', '.join(missing_required(values))} in "
                    f"{secrets or DEFAULT_SECRETS} and no terminal to ask on"
                )
            errs = [e for e in validate(values) if "missing" not in e] if values else []
            if errs:
                raise ProvisionError("; ".join(errs))
            return 0

        values = collect(secrets, allow_prompt=True)
        offset, size = nvs_offset_and_size()
        node = values["node_number"]
        set_keys = ", ".join(k for k in KEYS if k in values)
        print(f"provision: node {node}, IAX2 port {values['iax_port']}; writing {set_keys}")
        if "node_password" not in values:
            print("provision: no node_password: the node will run unregistered (LAN only)")
        flasher = None if args.no_flash else pick_flasher(args.flasher)
        with tempfile.TemporaryDirectory(prefix="asterism-nvs-") as tmp:
            os.chmod(tmp, 0o700)
            image = build_image(values, Path(tmp), size)
            if args.no_flash:
                if args.out:
                    shutil.copyfile(image, args.out)
                    os.chmod(args.out, 0o600)
                    print(f"provision: image written to {args.out} (contains secrets; delete it when done)")
                return 0
            assert flasher is not None
            print(f"provision: writing NVS image ({size // 1024} KiB) at {offset:#x} with {flasher}")
            flash_image(image, offset, args.port, flasher)
        print("provision: done. NVS is not encrypted: anyone with the board can read these values.")
        return 0
    except ProvisionError as e:
        print(f"provision: error: {e}", file=sys.stderr)
        return 1
    except (KeyboardInterrupt, EOFError):
        print("\nprovision: cancelled", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
