#!/usr/bin/env python3
"""Writes an Asterism board's configuration into its `nvs` flash partition.

The firmware image holds no credentials. At boot it reads Wi-Fi, node number,
node password and test settings from NVS (namespace `asterism`); this tool
puts them there:

1. reads `firmware/secrets.toml` (or --secrets PATH): `key = "value"` or
   `key=value` lines, `#` comments, and `[[client]]` tables (one per MD5
   client account: `username`, `secret`, `may_command`);
2. asks on the terminal for any required value that is missing (passphrase
   and node password hidden), and offers to save the answers to the secrets
   file (mode 600); for a client account with no secret, or an unusable
   one, offers to generate a random secret and save it in the file (it is
   never shown);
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

On a board that is not hardened, NVS is NOT encrypted: anyone with the
board can read these values back. On a hardened board (`harden`, see
docs/security.md) the image is encrypted with the board's NVS keys from
firmware/hardening.local/nvs-keys.bin: when that file exists, provision
asks the board (esptool get-security-info, read-only) whether flash
encryption is on, and encrypts only if it is.

Usage:
  provision.py [--secrets PATH] [--port PORT] [--flasher auto|espflash|esptool]
               [--check] [--no-flash --out FILE] [--reset-admin-password]
               [--yes] [--export FILE] [--nvs-key FILE | --plain-nvs]

  --check     only check that the values are available (or that a terminal
              is there to ask for them); used by `flash` before building
  --no-flash  build the image only; with --out FILE keep it (it contains
              secrets: delete it yourself)
  --reset-admin-password
              do not carry over the board's web UI admin password (without
              web_admin_password in the secrets file, provision otherwise
              reads the board's NVS first and keeps it)
  --yes       write even if the board has settings the file lacks or
              changes (provision reads the board first and lists them by
              name; without --yes it asks on a terminal, and refuses
              without one)
  --export FILE
              write the board's non-secret settings to FILE (new, mode 600)
              in secrets.toml form, to merge into your file; no secrets
  --nvs-key   encrypt the image with these NVS keys (a hardened board's);
              default: firmware/hardening.local/nvs-keys.bin if it exists
              and the board reports flash encryption on
  --plain-nvs write a plain image even if that key file exists
"""

from __future__ import annotations

import argparse
import base64
import csv
import getpass
import glob
import importlib.util
import os
import re
import secrets as secrets_rng
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from portlock import PortBusy, PortLock, ports_for  # noqa: E402

FIRMWARE = Path(__file__).resolve().parent.parent
DEFAULT_SECRETS = FIRMWARE / "secrets.toml"
PARTITIONS = FIRMWARE / "partitions.csv"
NAMESPACE = "asterism"
DEFAULT_IAX_PORT = 4569
# Written by `harden keys`. When it exists, provision asks the board whether
# flash encryption is on and encrypts the settings only if it is.
DEFAULT_NVS_KEY = FIRMWARE / "hardening.local" / "nvs-keys.bin"

# secrets.toml key -> (NVS key, NVS type, secret?). NVS keys are at most 15
# characters, hence the shorter names for the test client.
KEYS: dict[str, tuple[str, str, bool]] = {
    "wifi_ssid": ("wifi_ssid", "string", False),
    "wifi_pass": ("wifi_pass", "string", True),
    "node_number": ("node_number", "string", False),
    "node_password": ("node_password", "string", True),
    "iax_port": ("iax_port", "u16", False),
    "callsign": ("callsign", "string", False),
    # The single test client of earlier versions: still accepted, and
    # written as client account 0 (see clients_from), never to these keys.
    "test_client_user": ("test_user", "string", False),
    "test_client_secret": ("test_secret", "string", True),
    "test_may_command": ("test_may_cmd", "u8", False),
    "link_allowlist": ("link_allow", "string", False),
    "startup_link": ("startup_link", "string", False),
    "startup_link_mode": ("startup_mode", "string", False),
    "inbound_allow": ("in_allow", "string", False),
    "inbound_deny": ("in_deny", "string", False),
    "echo_test": ("echo_test", "u8", False),
    "status_led_gpio": ("status_led_gpio", "u8", False),
    "nodes": ("nodes", "string", False),
    "dns_domain": ("dns_domain", "string", False),
    "allow_same_nat": ("same_nat", "u8", False),
    "port_mapping": ("port_map", "u8", False),
    # Statpost (status reports to the AllStarLink stats service): off unless
    # `statpost` is true; see docs/configuration.md.
    "statpost": ("statpost", "u8", False),
    "statpost_url": ("statpost_url", "string", False),
    "statpost_interval": ("statpost_int", "string", False),
    # The mesh listener (E290 built with `--features mesh`), off unless `mesh`
    # is true, and the ElevenLabs voice that reads its messages out.
    "mesh": ("mesh", "u8", False),
    "mesh_network": ("mesh_net", "string", False),
    "mesh_channel": ("mesh_chan", "string", False),
    "mesh_key": ("mesh_key", "string", True),
    "mesh_radio": ("mesh_radio", "string", False),
    "tts_key": ("tts_key", "string", True),
    "tts_voice": ("tts_voice", "string", False),
    "announce": ("announce", "u8", False),
    "announce_mode": ("announce_mode", "string", False),
    # The LAN web UI (on when unset); see docs/configuration.md.
    "webui": ("webui", "u8", False),
    # One-shot update request (asterism-plugin-ota-esp32): the board fetches
    # this URL once after it starts, installs the package only if it is
    # signed with the board's key, then clears both keys.
    "ota_url": ("ota_url", "string", False),
    "ota_allow_older": ("ota_older", "u8", False),
    "button_gpio": ("button_gpio", "u8", False),
    "ble_boot_window": ("ble_boot_window", "u8", False),
    # Speaker volume, 0 to 100, on boards with a speaker (Nanit, MagTag).
    "volume": ("volume", "u8", False),
    # Lamp brightness, 0 (off) to 7 (full), on the Nanit.
    "brightness": ("brightness", "u8", False),
}
# The web UI's admin password. `web_admin_password` in secrets.toml is never
# written as text: provision stores the same salted record the firmware's web
# UI writes (asterism-plugin-webui, `password::set_admin_password`) under NVS
# key `webui_admin`. Record format, shared with the firmware and checked by a
# common test vector:  pbkdf2-sha256$<iterations>$<salt hex, 16 bytes>$<hash hex, 32 bytes>
ADMIN_KEY = "web_admin_password"
ADMIN_NVS_KEY = "webui_admin"
ADMIN_ITERATIONS = 20_000
ADMIN_MIN_LEN, ADMIN_MAX_LEN = 8, 128
# The default password (not a secret: it is documented). A new password
# equal to it is refused, as in the web UI (password::DEFAULT_PASSWORD).
DEFAULT_ADMIN_PASSWORD = "asterism"


def admin_policy_problem(pw: str) -> str | None:
    """Why `pw` cannot be the admin password (never contains it): the
    firmware's policy, 8 to 128 characters, one line, not the default."""
    import hmac

    if len(pw) < ADMIN_MIN_LEN:
        return f"{ADMIN_KEY} must be at least {ADMIN_MIN_LEN} characters"
    if len(pw) > ADMIN_MAX_LEN:
        return f"{ADMIN_KEY} must be at most {ADMIN_MAX_LEN} characters"
    if any(c in pw for c in "\n\r\0"):
        return f"{ADMIN_KEY} must be a single line"
    if hmac.compare_digest(pw.encode(), DEFAULT_ADMIN_PASSWORD.encode()):
        return f"{ADMIN_KEY} must not be the default password"
    return None


def admin_record(pw: str, salt: bytes | None = None) -> str:
    """The record stored under `webui_admin`; a fresh random salt unless one
    is given (tests)."""
    import hashlib

    salt = os.urandom(16) if salt is None else salt
    assert len(salt) == 16
    h = hashlib.pbkdf2_hmac("sha256", pw.encode(), salt, ADMIN_ITERATIONS)
    return f"pbkdf2-sha256${ADMIN_ITERATIONS}${salt.hex()}${h.hex()}"


def is_admin_record(v: str) -> bool:
    import re

    return re.fullmatch(r"pbkdf2-sha256\$[0-9]{1,7}\$[0-9a-fA-F]{32}\$[0-9a-fA-F]{64}", v) is not None


def nvs_read(image: bytes) -> dict[str, dict[str, int | str]]:
    """Every string and integer entry of an NVS partition image, by
    namespace: {namespace: {key: value}} (ESP-IDF NVS format: 4 KiB pages,
    32-byte header, entry-state bitmap, 126 entries of 32 bytes). Blobs are
    left out; no CRC repair. Empty for an erased image. Values may be
    secrets: never print them."""
    import struct

    page, entries = 4096, 126
    pages = []
    for off in range(0, len(image) - page + 1, page):
        state, seq = struct.unpack_from("<II", image, off)
        if state in (0xFFFFFFFE, 0xFFFFFFFC):  # active, full
            pages.append((seq, off))
    pages.sort()

    def walk():
        for _, off in pages:
            bitmap = image[off + 32:off + 64]
            i = 0
            while i < entries:
                st = (bitmap[i // 4] >> ((i % 4) * 2)) & 3
                e = off + 64 + 32 * i
                if st != 0b10:
                    i += 1
                    continue
                ns, typ, span = image[e], image[e + 1], image[e + 2]
                name = image[e + 8:e + 24].split(b"\0", 1)[0].decode("ascii", "replace")
                yield off, i, ns, typ, span, name, image[e + 24:e + 32]
                i += max(span, 1)

    names: dict[int, str] = {}
    for _, _, ns, typ, _, name, data in walk():
        if ns == 0 and typ == 0x01:
            names[data[0]] = name
    ints = {0x01: "<B", 0x11: "<b", 0x02: "<H", 0x12: "<h", 0x04: "<I", 0x14: "<i", 0x08: "<Q", 0x18: "<q"}
    out: dict[str, dict[str, int | str]] = {}
    for off, i, ns, typ, span, name, data in walk():
        if ns == 0 or ns not in names:
            continue
        if typ in ints:
            out.setdefault(names[ns], {})[name] = struct.unpack_from(ints[typ], data, 0)[0]
        elif typ == 0x21 and span >= 1:
            size = struct.unpack_from("<H", data, 0)[0]
            start = off + 64 + 32 * (i + 1)
            raw = image[start:start + size]
            out.setdefault(names[ns], {})[name] = raw.rstrip(b"\0").decode("utf-8", "replace")
    return out


def nvs_find_string(image: bytes, namespace: str, key: str) -> str | None:
    """String `key` of `namespace` in an NVS partition image, or None."""
    v = nvs_read(image).get(namespace, {}).get(key)
    return v if isinstance(v, str) else None


def nvs_names() -> dict[str, str]:
    """NVS key -> secrets.toml name, for messages and --export (client
    slots and the admin record are handled on their own)."""
    return {nvs: name for name, (nvs, _t, _s) in KEYS.items() if name not in LEGACY_CLIENT_KEYS}


def secret_nvs_keys() -> set[str]:
    return {nvs for _name, (nvs, _t, secret) in KEYS.items() if secret}


def board_accounts(ns: dict[str, int | str]) -> dict[str, tuple[str | None, int]]:
    """Client accounts in one namespace's entries: {username: (secret,
    may_command)}, slots cl0..cl7 and the earlier test client."""
    out: dict[str, tuple[str | None, int]] = {}
    slots = [(f"cl{n}_user", f"cl{n}_secret", f"cl{n}_cmd") for n in range(MAX_CLIENTS)]
    slots.append(("test_user", "test_secret", "test_may_cmd"))
    for uk, sk, ck in slots:
        u = ns.get(uk)
        if isinstance(u, str) and u:
            sec = ns.get(sk)
            out[u] = (sec if isinstance(sec, str) else None, int(ns.get(ck, 0) or 0))
    return out


def account_keys(key: str) -> bool:
    return bool(re.fullmatch(r"cl[0-7]_(user|secret|cmd)|test_(user|secret|may_cmd)", key))


def rows_to_entries(rows: list[list[str]]) -> dict[str, int | str]:
    """The namespace entries the CSV rows describe."""
    out: dict[str, int | str] = {}
    for key, kind, enc, value in rows[2:]:
        if kind != "data":
            continue
        out[key] = value if enc == "string" else int(value)
    return out


def settings_diff(
    board: dict[str, dict[str, int | str]],
    intended: dict[str, int | str],
    admin: str,
) -> tuple[list[str], list[str]]:
    """What writing `intended` (namespace asterism) would discard on the
    board: (on the board but not in the file, changed). Names only: setting
    names, client usernames, never values. `admin` says what happens to the
    web UI admin password: "kept", "set" or "reset"."""
    ns = board.get(NAMESPACE, {})
    missing: list[str] = []
    changed: list[str] = []
    for key in sorted(ns):
        if account_keys(key) or key == ADMIN_NVS_KEY:
            continue
        name = nvs_names().get(key, key)
        if key not in intended:
            missing.append(name)
        elif ns[key] != intended[key]:
            changed.append(name)
    have, want = board_accounts(ns), board_accounts(intended)
    for user in sorted(have):
        if user not in want:
            missing.append(f'client account "{user}"')
            continue
        (s1, c1), (s2, c2) = have[user], want[user]
        if s1 != s2:
            changed.append(f'client account "{user}" (secret)')
        if c1 != c2:
            changed.append(f'client account "{user}" (may_command)')
    if ADMIN_NVS_KEY in ns:
        if admin == "reset":
            missing.append("web UI admin password (it returns to the default)")
        elif admin == "set":
            changed.append(ADMIN_KEY)
    if board.get("ota", {}).get("auto") == 1:
        missing.append("automatic updates (on; set in the web UI)")
    return missing, changed


def export_text(board: dict[str, dict[str, int | str]]) -> str:
    """The board's non-secret settings in secrets.toml form."""
    ns = board.get(NAMESPACE, {})
    lines = [
        "# Settings read back from the board by `provision --export`.",
        "# Secrets are not exported: merge this into your secrets.toml and keep",
        "# your own wifi_pass, node_password, client secrets and web_admin_password.",
        "",
    ]
    for key in sorted(ns):
        if account_keys(key) or key == ADMIN_NVS_KEY:
            continue
        name = nvs_names().get(key)
        if name is None:
            lines.append(f"# {key}: on the board, not a provisioning key; not exported")
            continue
        if key in secret_nvs_keys():
            lines.append(f"# {name}: on the board, a secret; not exported")
            continue
        v = ns[key]
        if name in BOOL_KEYS:
            lines.append(f'{name} = "{"true" if v else "false"}"')
        else:
            lines.append(f"{name} = {quote(str(v))}")
    if ADMIN_NVS_KEY in ns:
        lines.append("# web_admin_password: on the board as a salted hash; cannot be exported")
    if board.get("ota", {}).get("auto") == 1:
        lines.append("# automatic updates are on (set in the web UI; provision does not keep them)")
    for user, (_sec, cmd) in sorted(board_accounts(ns).items()):
        lines += [
            "",
            "[[client]]",
            f"username = {quote(user)}",
            "# secret: on the board; not exported (put the client's secret here)",
            f'may_command = "{"true" if cmd else "false"}"',
        ]
    return "\n".join(lines) + "\n"


def confirm_discard(missing: list[str], changed: list[str], yes: bool) -> None:
    """Shows what the write would discard, by name, and asks (or needs
    --yes)."""
    if not missing and not changed:
        print("provision: the board has no settings that are not in your file")
        return
    if missing:
        print("provision: on the board, not in your file: " + ", ".join(missing))
    if changed:
        print("provision: changed (your file differs from the board): " + ", ".join(changed))
    if yes:
        print("provision: --yes: writing your file's settings; the above are discarded")
        return
    if not interactive():
        raise ProvisionError(
            "the board has settings that writing your file would discard (listed above). "
            "Save them with `provision --export FILE` and merge them into your file, "
            "or run with --yes to discard them"
        )
    a = ask("Write your file's settings and discard these? [y/N]", False, "n")
    if not a.lower().startswith("y"):
        raise ProvisionError("not written; the board is unchanged (`provision --export FILE` saves its settings)")


def read_nvs(offset: int, size: int, port: str | None, flasher: str, out: Path) -> bytes:
    """Reads the board's current NVS partition."""
    if flasher == "esptool":
        cmd = esptool_cmd() + ["--chip", "auto"]
        if port:
            cmd += ["--port", port]
        cmd += ["read-flash", hex(offset), hex(size), str(out)]
    else:
        cmd = ["espflash", "read-flash", "--non-interactive"]
        if port:
            cmd += ["--port", port]
        cmd += [hex(offset), hex(size), str(out)]
    # Under the port lock as well: espflash run while a monitor holds the
    # port fails, and on the E290 it left the chip in download mode.
    try:
        with PortLock(ports_for(port), "provision", check_open=True):
            r = subprocess.run(cmd, capture_output=True, text=True)
    except PortBusy as e:
        raise ProvisionError(str(e)) from None
    if r.returncode != 0 or not out.exists():
        raise ProvisionError(
            f"could not read the board's NVS partition to keep its web UI admin password ({flasher} exit {r.returncode}). "
            f"Check the connection, set {ADMIN_KEY} in the secrets file, or pass --reset-admin-password"
        )
    return out.read_bytes()


# u8 keys written as 1 or 0 from true/false.
BOOL_KEYS = ("echo_test", "test_may_command", "allow_same_nat", "port_mapping", "statpost", "mesh", "announce", "webui", "ota_allow_older", "ble_boot_window")
BOOL_WORDS = ("1", "0", "true", "false", "yes", "no", "on", "off")
# Meshtastic's presets (kHz, spreading factor, coding rate): its default
# channel is named after them.
MESHTASTIC_PRESETS = {(500, 7, 5), (250, 7, 5), (250, 8, 5), (500, 9, 5), (250, 9, 5), (250, 10, 5),
                      (500, 11, 8), (250, 11, 5), (125, 11, 8)}
# LoRa bandwidths the radio has.
LORA_KHZ = (7.81, 10.42, 15.63, 20.83, 31.25, 41.67, 62.5, 125, 250, 500)
# Most entries in `nodes` (MAX_NODE_TABLE in the firmware's config.rs).
MAX_NODE_TABLE = 16
# Settings that are comma-separated node numbers.
NODE_LISTS = ("link_allowlist", "inbound_allow", "inbound_deny")
LEGACY_CLIENT_KEYS = ("test_client_user", "test_client_secret", "test_may_command")

# Client accounts: `[[client]]` tables, written to NVS slots cl0 to cl7.
# The rules are asterism-device-config's (crates/asterism-device-config),
# which the firmware uses to read them back.
CLIENT_KEYS = ("username", "secret", "may_command")
MAX_CLIENTS = 8
MIN_SECRET_LEN = 24
MAX_SECRET_LEN = 128
MAX_USERNAME_LEN = 32
RESERVED_USERNAMES = ("radio", "allstar-public")

# GPIOs the generic ESP32-S3 build accepts for `status_led_gpio` (see
# firmware/asterism-esp32s3-generic/src/board.rs).
LED_GPIOS = {1, 2, *range(4, 19), 21, *range(38, 43), 47, 48}
# GPIOs it accepts for `button_gpio`: the same, plus GPIO0 (the BOOT button
# on most boards).
BUTTON_GPIOS = {0, *LED_GPIOS}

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


class ClientTable:
    """One `[[client]]` table, or the earlier test_client_* keys. Line
    numbers (0-based) let provision put a generated secret in the file.
    (Not a dataclass: other tools load this file without importing it.)"""

    def __init__(self, label: str, header_line: int | None = None, legacy: bool = False):
        self.label = label
        self.values: dict[str, str] = {}
        self.lines: dict[str, int] = {}
        self.header_line = header_line
        self.legacy = legacy

    def __repr__(self) -> str:
        # Never the secret.
        return f"ClientTable({self.label!r}, username={self.username!r})"

    @property
    def username(self) -> str | None:
        return self.values.get("username")

    @property
    def secret(self) -> str | None:
        return self.values.get("secret")

    @property
    def may_command(self) -> bool:
        return truthy(self.values.get("may_command", "false"))

    def name(self) -> str:
        """How messages name it: the username when it is valid (usernames
        are not secret), else its position."""
        u = self.username
        return f'client "{u}"' if u and username_problem(u) is None else self.label


def parse_document(text: str) -> tuple[dict[str, str], list[ClientTable]]:
    """Top-level keys and `[[client]]` tables. `key = "value"`, `key=value`,
    quotes optional; `#` comment lines ignored. A bare value is taken
    verbatim (a `#` inside it is part of it, as passphrases may contain
    one). Keys after a `[[client]]` line belong to that client until the
    next `[...]` line; other `[section]` lines are ignored."""
    out: dict[str, str] = {}
    clients: list[ClientTable] = []
    current: ClientTable | None = None
    for i, raw in enumerate(text.splitlines()):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            if line.replace(" ", "") == "[[client]]":
                current = ClientTable(label=f"[[client]] number {len(clients) + 1}", header_line=i)
                clients.append(current)
            else:
                current = None
            continue
        if "=" not in line:
            continue
        k, v = line.split("=", 1)
        k, v = k.strip(), unquote(v.strip())
        if current is not None:
            current.values[k] = v
            current.lines[k] = i
        else:
            out[k] = v
    return out, clients


def parse_secrets(text: str) -> dict[str, str]:
    """The top-level keys only (see parse_document)."""
    return parse_document(text)[0]


def quote(v: str) -> str:
    return '"' + v.replace("\\", "\\\\").replace('"', '\\"') + '"'


def truthy(v: str) -> bool:
    return v.strip().lower() in ("1", "true", "yes", "on")


def split_list(v: str) -> list[str]:
    return [e for e in v.replace(",", " ").split() if e]


def username_problem(u: str) -> str | None:
    """Same rules as asterism_device_config::username_problem."""
    if not (1 <= len(u) <= MAX_USERNAME_LEN) or not re.fullmatch(r"[A-Za-z0-9._-]+", u):
        return f"username must be 1 to {MAX_USERNAME_LEN} letters, digits, ., _ or -"
    if u in RESERVED_USERNAMES:
        return "username must not be radio or allstar-public"
    return None


def secret_problem(s: str) -> str | None:
    """Same rules as asterism_device_config::secret_problem. Describes the
    problem, never the value."""
    raw = s.encode()
    if len(raw) < MIN_SECRET_LEN:
        return f"secret is shorter than {MIN_SECRET_LEN} characters"
    if len(raw) > MAX_SECRET_LEN:
        return f"secret is longer than {MAX_SECRET_LEN} characters"
    if not all(0x21 <= b <= 0x7E for b in raw):
        return "secret must be printable ASCII without spaces"
    return None


def generate_secret() -> str:
    """A random secret: 32 characters of A-Z, a-z, 0-9, - and _ (192 bits)."""
    return secrets_rng.token_urlsafe(24)


def clients_from(values: dict[str, str], tables: list[ClientTable]) -> list[ClientTable]:
    """Every client account, in NVS slot order: the earlier single test
    client (test_client_user/test_client_secret/test_may_command) first,
    then the `[[client]]` tables in file order."""
    out = []
    # Empty values count as unset, as they always have for these keys.
    legacy = ClientTable(label="test_client_user/test_client_secret", legacy=True)
    for k, ck in zip(LEGACY_CLIENT_KEYS[:2], CLIENT_KEYS[:2]):
        if values.get(k):
            legacy.values[ck] = values[k]
    if legacy.values:
        if "test_may_command" in values:
            legacy.values["may_command"] = values["test_may_command"]
        out.append(legacy)
    return out + list(tables)


def client_problems(clients: list[ClientTable]) -> tuple[list[str], list[tuple[ClientTable, str]]]:
    """(problems other than secrets, [(client, why its secret is missing or
    unusable)]). Messages name clients by username or position, never a
    secret. A generated secret fixes the second kind."""
    errs: list[str] = []
    weak: list[tuple[ClientTable, str]] = []
    if len(clients) > MAX_CLIENTS:
        errs.append(f"at most {MAX_CLIENTS} client accounts (test_client_user counts as one)")
    seen: set[str] = set()
    for c in clients:
        if not c.legacy:
            for k in c.values:
                if k not in CLIENT_KEYS:
                    errs.append(f"{c.name()}: unknown key {k!r} (expected {', '.join(CLIENT_KEYS)})")
        u = c.username
        if u is None:
            errs.append("test_client_user is empty" if c.legacy else f"{c.name()}: username is missing")
        else:
            p = username_problem(u)
            if p:
                errs.append(f"{c.name()}: {p}")
            elif u in seen:
                errs.append(f"{c.name()} is listed twice")
            seen.add(u)
        if "may_command" in c.values and c.values["may_command"].strip().lower() not in BOOL_WORDS:
            errs.append(f"{c.name()}: may_command must be true or false")
        if c.secret is None:
            if c.legacy:
                errs.append("test_client_secret is empty")
            else:
                weak.append((c, "secret is missing"))
        else:
            p = secret_problem(c.secret)
            if p:
                weak.append((c, p))
    return errs, weak


def write_private(path: Path, text: str) -> None:
    """Replaces `path` with `text`, mode 600, through a temporary file."""
    tmp = path.with_name(path.name + ".provision-tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(text)
    os.chmod(tmp, stat.S_IRUSR | stat.S_IWUSR)
    os.replace(tmp, path)


def store_secret(path: Path, client: ClientTable, secret: str) -> None:
    """Puts `secret = "..."` into that `[[client]]` table in the file:
    replacing its secret line, or right after its `[[client]]` line."""
    lines = path.read_text().splitlines(keepends=True)
    line = f"secret = {quote(secret)}\n"
    if "secret" in client.lines:
        i = client.lines["secret"]
        indent = lines[i][: len(lines[i]) - len(lines[i].lstrip())]
        lines[i] = indent + line
    else:
        assert client.header_line is not None
        i = client.header_line
        if not lines[i].endswith("\n"):
            lines[i] += "\n"
        lines.insert(i + 1, line)
    write_private(path, "".join(lines))


def weak_secret_message(c: ClientTable, why: str) -> str:
    if c.legacy:
        return (
            f"test_client_secret: {why}. Replace it with at least {MIN_SECRET_LEN} random characters, or move "
            "the client into a [[client]] table without a secret and run `provision` in a terminal to generate one"
        )
    return (
        f"{c.name()}: {why}. Set one of at least {MIN_SECRET_LEN} random characters, or run `provision` "
        "in a terminal and let it generate one"
    )


def settle_clients(path: Path | None, values: dict[str, str], allow_prompt: bool) -> list[ClientTable]:
    """The client accounts, checked. On a terminal, a `[[client]]` table
    whose secret is missing or unusable gets the offer of a random one,
    saved in the file and never shown."""
    while True:
        tables = parse_document(path.read_text())[1] if path and path.exists() else []
        clients = clients_from(values, tables)
        errs, weak = client_problems(clients)
        if errs:
            raise ProvisionError("; ".join(errs))
        if not weak:
            return clients
        c, why = weak[0]
        if c.legacy or path is None or not (allow_prompt and interactive()):
            raise ProvisionError("; ".join(weak_secret_message(c, why) for c, why in weak))
        q = f"{c.name()}: {why}. Generate a random {len(generate_secret())}-character secret and save it in {path}? [Y/n]"
        if not ask(q, False, "y").lower().startswith("y"):
            raise ProvisionError(weak_secret_message(c, why))
        store_secret(path, c, generate_secret())
        print(
            f"provision: saved a new secret for {c.name()} in {path}. It is not shown here: "
            "open the file in your editor and copy it into that client."
        )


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


def valid_statpost_url(u: str) -> bool:
    """The rules of asterism-plugin-statpost's check_url (the firmware's)."""
    u = u.strip()
    if not u or len(u) > 200 or not u.isascii() or any(c in u for c in " ?#") \
            or any(ord(c) < 0x20 or ord(c) == 0x7f for c in u):
        return False
    m = re.fullmatch(r"(?i:https?)://([^/]*)(/.*)?", u)
    if not m or "@" in m[1]:
        return False
    host, port = m[1], None
    if host.startswith("["):
        end = host.find("]")
        if end < 0:
            return False
        host, rest = host[:end + 1], host[end + 1:]
        if rest:
            if not rest.startswith(":"):
                return False
            port = rest[1:]
    elif ":" in host:
        host, _, port = host.rpartition(":")
    if host in ("", "[]"):
        return False
    return port is None or (port.isascii() and port.isdigit() and 1 <= int(port) <= 65535)


def mesh_problem(values: dict[str, str]) -> str | None:
    """The rules of asterism-device-config's mesh.rs (the firmware's)."""
    name = values.get("mesh_channel", "").strip()
    key = values.get("mesh_key", "").strip()
    network = values.get("mesh_network", "").strip() or "meshcore"
    if network not in ("meshcore", "meshtastic"):
        return "mesh_network must be meshcore or meshtastic"
    tastic = network == "meshtastic"
    if tastic and not (1 <= len(name.encode()) <= 11 and name.isprintable()):
        return "mesh_channel must be Public or a Meshtastic channel's name (1 to 11 bytes)"
    if not 1 <= len(name.encode()) <= 31 or name == "#" or not name.isprintable():
        return "mesh_channel must be Public, a #name, or a private channel's name (1 to 31 characters)"
    if name.lower() == "public" or (name.startswith("#") and not tastic):
        if key:
            return "mesh_key: `Public` and `#name` channels take no key"
    else:
        raw, digits = b"", key.removeprefix("0x")
        if re.fullmatch(r"[0-9A-Fa-f]{32}|[0-9A-Fa-f]{64}", digits) \
                or (tastic and re.fullmatch(r"0x[0-9A-Fa-f]{2}", key)):
            raw = bytes.fromhex(digits)
        elif re.fullmatch(r"[A-Za-z0-9+/]{22}(==)?|[A-Za-z0-9+/]{43}=?", key) \
                or (tastic and re.fullmatch(r"[A-Za-z0-9+/][AQgw](==)?", key)):
            raw = base64.b64decode(key + "=" * (-len(key) % 4))
        if not any(raw):
            return "mesh_key must be the channel's key: 32 or 64 hex digits, or base64 of 16 or 32 bytes"
    radio = [p.strip() for p in (values.get("mesh_radio", "").strip()
                                 or ("906.875,250,11,5" if tastic else "910.525,62.5,7,5")).split(",")]
    if len(radio) != 4 or not re.fullmatch(r"\d{3}(\.\d{1,6})?", radio[0]) \
            or not re.fullmatch(r"\d{1,3}(\.\d{1,3})?", radio[1]) \
            or not (863 <= float(radio[0]) <= 870 or 902 <= float(radio[0]) <= 928) \
            or not any(abs(float(radio[1]) - b) * 200 <= b for b in LORA_KHZ) \
            or not re.fullmatch(r"[5-9]|1[0-2]", radio[2]) or not re.fullmatch(r"[5-8]", radio[3]):
        return "mesh_radio must be MHz,kHz,spreading factor,coding rate, like 910.525,62.5,7,5"
    if tastic and name.lower() == "public" \
            and (round(float(radio[1])), int(radio[2]), int(radio[3])) not in MESHTASTIC_PRESETS:
        return "mesh_channel: `Public` needs the radio settings of a Meshtastic preset"
    if not re.fullmatch(r"[A-Za-z0-9_-]{16,128}", values.get("tts_key", "").strip()):
        return "tts_key must be an ElevenLabs API key"
    if not re.fullmatch(r"([A-Za-z0-9]{8,64})?", values.get("tts_voice", "").strip()):
        return "tts_voice must be an ElevenLabs voice ID"
    return None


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
    if "nodes" in values:
        problem = node_table_problem(values["nodes"])
        if problem:
            errs.append(problem)
    if "dns_domain" in values and not valid_domain(values["dns_domain"]):
        errs.append("dns_domain is not a DNS name")
    for k in NODE_LISTS:
        if k in values:
            nodes = split_list(values[k])
            if not nodes or not all(n.isascii() and n.isdigit() and 1 <= len(n) <= 10 for n in nodes):
                errs.append(f"{k} must be comma-separated node numbers")
    if "startup_link" in values:
        s = values["startup_link"].strip()
        if not (s.isascii() and s.isdigit() and 1 <= len(s) <= 10):
            errs.append("startup_link must be one node number")
        elif s == node:
            errs.append("startup_link is this node's own number")
        elif "link_allowlist" in values and s not in split_list(values["link_allowlist"]):
            errs.append("startup_link is not in link_allowlist")
    if "startup_link_mode" in values and values["startup_link_mode"] not in ("monitor", "transceive"):
        errs.append("startup_link_mode must be monitor or transceive")
    if "ota_url" in values:
        u = values["ota_url"].strip()
        if not (u.startswith("http://") or u.startswith("https://")) or len(u) > 500 or " " in u:
            errs.append("ota_url must be an http:// or https:// URL (at most 500 characters)")
    if "ota_allow_older" in values and "ota_url" not in values:
        errs.append("ota_allow_older goes with ota_url")
    gpios = {}
    for k, allowed in (("status_led_gpio", LED_GPIOS), ("button_gpio", BUTTON_GPIOS)):
        if k in values:
            g = values[k].strip()
            if g.isascii() and g.isdigit() and int(g) in allowed:
                gpios[k] = int(g)
            else:
                errs.append(f"{k} must be one of " + ",".join(map(str, sorted(allowed))))
    if len(gpios) == 2 and gpios["status_led_gpio"] == gpios["button_gpio"]:
        errs.append("button_gpio and status_led_gpio must be different GPIOs")
    if "volume" in values:
        v = values["volume"].strip()
        if not (v.isascii() and v.isdigit() and int(v) <= 100):
            errs.append("volume must be 0 to 100")
    if "brightness" in values:
        v = values["brightness"].strip()
        if not (v.isascii() and v.isdigit() and int(v) <= 7):
            errs.append("brightness must be 0 to 7")
    if "statpost_url" in values and not valid_statpost_url(values["statpost_url"]):
        errs.append("statpost_url must be an http:// or https:// URL with a host and no user@, ? or # "
                    "(at most 200 characters)")
    if "statpost_interval" in values:
        v = values["statpost_interval"].strip()
        if not (v.isascii() and v.isdigit() and 30 <= int(v) <= 600):
            errs.append("statpost_interval must be 30 to 600 (seconds)")
    if values.get("mesh", "").strip().lower() in ("1", "true", "yes", "on"):
        problem = mesh_problem(values)
        if problem:
            errs.append(problem)
    if "announce_mode" in values and values["announce_mode"] not in ("local", "all"):
        errs.append("announce_mode must be local or all")
    for k in BOOL_KEYS:
        if k in values and values[k].strip().lower() not in BOOL_WORDS:
            errs.append(f"{k} must be true or false")
    if ADMIN_KEY in values:
        problem = admin_policy_problem(values[ADMIN_KEY])
        if problem:
            errs.append(problem)
    for k, v in values.items():
        if k == ADMIN_KEY:
            continue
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
    new = [f"{k} = {quote(v)}\n" for k, v in answers.items()]
    if path.exists():
        lines = path.read_text().splitlines(keepends=True)
        first_table = next((i for i, l in enumerate(lines) if l.strip().startswith("[")), None)
        if first_table is not None:
            # Top-level keys must come before the first [[client]] table.
            write_private(path, "".join(lines[:first_table] + new + lines[first_table:]))
            return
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


def collect(secrets: Path | None, allow_prompt: bool) -> tuple[dict[str, str], list[ClientTable]]:
    values: dict[str, str] = {}
    if secrets and secrets.exists():
        mode = secrets.stat().st_mode & 0o777
        if mode & 0o077:
            print(f"warning: {secrets} is readable by others (mode {mode:o}); chmod 600 it")
        values = parse_secrets(secrets.read_text())
        unknown = sorted(k for k in values if k not in KEYS and k != ADMIN_KEY)
        for k in unknown:
            print(f"warning: ignoring unknown key {k!r} in {secrets.name}")
        values = {k: v for k, v in values.items() if k in KEYS or k == ADMIN_KEY}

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
    clients = settle_clients(secrets, values, allow_prompt)
    values.setdefault("iax_port", str(DEFAULT_IAX_PORT))
    return values, clients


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


def nvs_rows(values: dict[str, str], clients: list[ClientTable]) -> list[list[str]]:
    """The rows of the NVS generator's CSV (they include secrets). Client
    accounts go to slots cl0, cl1, ... in order (see clients_from); the
    earlier test_client_* keys are never written as such."""
    rows = [["key", "type", "encoding", "value"], [NAMESPACE, "namespace", "", ""]]
    for k, (nvs_key, enc, _secret) in KEYS.items():
        if k not in values or k in LEGACY_CLIENT_KEYS:
            continue
        v = values[k]
        if k in BOOL_KEYS:
            v = "1" if truthy(v) else "0"
        elif k in NODE_LISTS or k == "nodes":
            v = ",".join(split_list(v))
        elif k in ("status_led_gpio", "button_gpio"):
            v = str(int(v))
        rows.append([nvs_key, "data", enc, v])
    for n, c in enumerate(clients):
        assert c.username is not None and c.secret is not None
        rows.append([f"cl{n}_user", "data", "string", c.username])
        rows.append([f"cl{n}_secret", "data", "string", c.secret])
        rows.append([f"cl{n}_cmd", "data", "u8", "1" if c.may_command else "0"])
    return rows


def write_rows(rows: list[list[str]], path: Path) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", newline="") as f:
        csv.writer(f, quoting=csv.QUOTE_MINIMAL).writerows(rows)


def build_image(
    values: dict[str, str],
    clients: list[ClientTable],
    workdir: Path,
    size: int,
    admin: str | None = None,
    encrypt_with: Path | None = None,
) -> Path:
    """`admin`: an existing admin password record to carry over (used when
    `web_admin_password` is not set). `encrypt_with`: the board's NVS keys
    (a hardened board)."""
    csv_path = workdir / "nvs.csv"
    bin_path = workdir / "nvs.bin"
    rows = nvs_rows(values, clients)
    # The web UI admin password is never written as text: a fresh salted
    # record from web_admin_password, or the board's record carried over.
    if ADMIN_KEY in values:
        rows.append([ADMIN_NVS_KEY, "data", "string", admin_record(values[ADMIN_KEY])])
    elif admin is not None:
        rows.append([ADMIN_NVS_KEY, "data", "string", admin])
    write_rows(rows, csv_path)
    if encrypt_with is None:
        cmd = ["generate", str(csv_path), str(bin_path), hex(size)]
    else:
        # XTS-encrypted with the board's NVS keys (encrypted NVS, as a
        # hardened build's nvs_flash_init expects).
        cmd = ["encrypt", str(csv_path), str(bin_path), hex(size), "--inputkey", str(encrypt_with)]
    r = subprocess.run(
        [nvs_python(), "-m", "esp_idf_nvs_partition_gen", *cmd],
        capture_output=True,
        text=True,
        cwd=workdir,
    )
    if r.returncode != 0 or not bin_path.exists():
        # The generator's messages name keys, not values; show only its last
        # line to be safe.
        last = (r.stdout + r.stderr).strip().splitlines()[-1:] or ["(no output)"]
        raise ProvisionError(f"NVS image generation failed: {last[0]}")
    return bin_path


def esptool_cmd() -> list[str]:
    """esptool from this Python if it has it, else the `esptool` command on
    PATH (devenv's, which the MagTag's flashing uses)."""
    if importlib.util.find_spec("esptool") is not None:
        return [sys.executable, "-m", "esptool"]
    found = shutil.which("esptool")
    if found:
        return [found]
    raise ProvisionError("esptool is not installed (see requirements-provision.txt)")


def board_flash_encrypted(port: str | None) -> bool:
    """Whether the board on the port has flash encryption on, from
    `esptool get-security-info` (read-only: it reads eFuses and changes
    nothing). Works in Secure Download Mode too."""
    cmd = esptool_cmd()
    if port:
        cmd += ["--port", port]
    cmd += ["get-security-info"]
    try:
        with PortLock(ports_for(port), "provision", check_open=True):
            r = subprocess.run(cmd, capture_output=True, text=True)
    except PortBusy as e:
        raise ProvisionError(str(e)) from None
    m = re.search(r"Flash Encryption:\s*(Enabled|Disabled)", r.stdout)
    if r.returncode != 0 or not m:
        raise ProvisionError(
            "could not ask the board whether it is hardened (esptool get-security-info); "
            "pass --nvs-key for a hardened board or --plain-nvs for one that is not"
        )
    return m.group(1) == "Enabled"


def pick_flasher(choice: str) -> str:
    """espflash if it is on PATH, else esptool (this Python's, or on PATH)."""
    has_espflash = shutil.which("espflash") is not None
    has_esptool = importlib.util.find_spec("esptool") is not None or shutil.which("esptool") is not None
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


def flash_image(image: Path, offset: int, port: str | None, flasher: str, no_stub: bool = False,
                nvs_encrypted: bool = False) -> None:
    # A hardened board in release mode is in Secure Download Mode, which
    # takes flash writes from the ROM loader only (no stub).
    if flasher == "esptool":
        cmd = esptool_cmd() + ["--chip", "auto"]
        if port:
            cmd += ["--port", port]
        if no_stub:
            cmd += ["--no-stub"]
        cmd += ["write-flash"]
        if nvs_encrypted:
            # esptool refuses a plaintext write to a board with flash
            # encryption and Secure Download Mode on unless forced. The NVS
            # partition is not flash-encrypted by design: this image is
            # already encrypted with the board's NVS keys (nvs_flash_init's
            # own XTS scheme), so writing it as it is is right.
            cmd += ["--force"]
        cmd += [hex(offset), str(image)]
    else:
        cmd = ["espflash", "write-bin", "--non-interactive"]
        if port:
            cmd += ["--port", port]
        if no_stub:
            cmd += ["--no-stub"]
        cmd += [hex(offset), str(image)]
    # One user of the port at a time: a monitor reading the port would stall
    # the flasher (portlock.py).
    try:
        with PortLock(ports_for(port), "provision", check_open=True):
            r = subprocess.run(cmd)
    except PortBusy as e:
        raise ProvisionError(str(e)) from None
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
    ap.add_argument("--yes", action="store_true", help="write even if the board has settings your file lacks or changes")
    ap.add_argument("--export", type=Path, metavar="FILE", help="write the board's non-secret settings to FILE in secrets.toml form, and stop")
    ap.add_argument(
        "--reset-admin-password",
        action="store_true",
        help="do not keep the board's web UI admin password: it returns to the default",
    )
    ap.add_argument("--nvs-key", type=Path, default=None, help="encrypt with these NVS keys (hardened board)")
    ap.add_argument("--plain-nvs", action="store_true", help="never encrypt, even if the key file exists")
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
                values, tables = parse_document(secrets.read_text())
            else:
                values, tables = {}, []
            if missing_required(values) and not interactive():
                raise ProvisionError(
                    f"missing {', '.join(missing_required(values))} in "
                    f"{secrets or DEFAULT_SECRETS} and no terminal to ask on"
                )
            errs = [e for e in validate(values) if "missing" not in e] if values else []
            client_errs, weak = client_problems(clients_from(values, tables))
            errs += client_errs
            # provision offers to generate missing or short secrets on a terminal.
            errs += [weak_secret_message(c, why) for c, why in weak if c.legacy or not interactive()]
            if errs:
                raise ProvisionError("; ".join(errs))
            return 0

        if args.export:
            if not args.plain_nvs and (args.nvs_key or (DEFAULT_NVS_KEY.exists() and board_flash_encrypted(args.port))):
                raise ProvisionError(
                    "--export cannot read a hardened board's settings: they are encrypted "
                    "(--plain-nvs if this board is not hardened)"
                )
            offset, size = nvs_offset_and_size()
            flasher = pick_flasher(args.flasher)
            with tempfile.TemporaryDirectory(prefix="asterism-nvs-") as tmp:
                os.chmod(tmp, 0o700)
                board = nvs_read(read_nvs(offset, size, args.port, flasher, Path(tmp) / "current.bin"))
            fd = os.open(args.export, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write(export_text(board))
            print(f"provision: the board's non-secret settings are in {args.export} (secrets are not exported)")
            return 0

        values, clients = collect(secrets, allow_prompt=True)
        offset, size = nvs_offset_and_size()
        nvs_key = None if args.plain_nvs else args.nvs_key
        if nvs_key is None and not args.plain_nvs and not args.no_flash and DEFAULT_NVS_KEY.exists():
            # Hardening keys on this computer do not make every board
            # hardened: ask this one. An unhardened board cannot read
            # encrypted settings.
            if board_flash_encrypted(args.port):
                nvs_key = DEFAULT_NVS_KEY
            else:
                print("provision: this board does not have flash encryption on: writing plain "
                      f"settings (the NVS keys in firmware/hardening.local are for hardened boards)")
        elif nvs_key is None and not args.plain_nvs and not args.no_flash:
            # No keys here: a hardened board would get settings it cannot
            # read. Ask it if esptool can; without esptool, carry on.
            try:
                hardened = board_flash_encrypted(args.port)
            except ProvisionError:
                hardened = False
            if hardened:
                raise ProvisionError(
                    "this board is hardened (flash encryption on), and its NVS keys are not in this "
                    "checkout (firmware/hardening.local/nvs-keys.bin): plain settings would leave it "
                    "with none. Provision from the checkout that hardened it, or pass --nvs-key FILE"
                )
        if nvs_key is not None:
            if not nvs_key.exists():
                raise ProvisionError(f"--nvs-key {nvs_key} does not exist")
            print(f"provision: encrypting the settings with the NVS keys in {nvs_key} (hardened board)")
        node = values["node_number"]
        set_keys = ", ".join(k for k in KEYS if k in values and k not in LEGACY_CLIENT_KEYS)
        print(f"provision: node {node}, IAX2 port {values['iax_port']}; writing {set_keys}")
        if clients:
            names = ", ".join(f"{c.username}{' (may command)' if c.may_command else ''}" for c in clients)
            print(f"provision: {len(clients)} client account(s): {names}")
        else:
            print("provision: no client accounts (no IAX client can log in)")
        if any(c.legacy for c in clients):
            print(
                "provision: note: test_client_user/test_client_secret/test_may_command are written as "
                "client account 1; [[client]] tables are the current form (see secrets.toml.example)"
            )
        if "node_password" not in values:
            print("provision: no node_password: the node will run unregistered (LAN only)")
        flasher = None if args.no_flash else pick_flasher(args.flasher)
        if flasher == "espflash" and args.flasher == "auto" and nvs_key is not None:
            # A hardened board in release mode is in Secure Download Mode,
            # where espflash cannot connect (it reads registers); esptool can.
            try:
                flasher = pick_flasher("esptool")
            except ProvisionError:
                pass
        if ADMIN_KEY in values:
            print("provision: web UI admin password: set from the secrets file (stored as a salted hash)")
        with tempfile.TemporaryDirectory(prefix="asterism-nvs-") as tmp:
            os.chmod(tmp, 0o700)
            # Writing the image replaces the whole partition, so an admin
            # password set in the web UI is read back first and carried over.
            # It also compares the board's settings with the file's, so
            # nothing made on the device is discarded without a word.
            admin = None
            if not args.no_flash and nvs_key is not None:
                # A hardened board's settings are encrypted: they cannot be
                # read back here, to compare or to carry the admin password.
                print(
                    "provision: hardened board: its settings are encrypted, so they are not read, "
                    "compared or carried over"
                )
                if ADMIN_KEY not in values:
                    print("provision: web UI admin password: not kept; it is the default until changed")
                if not args.yes:
                    if not interactive():
                        raise ProvisionError(
                            "a hardened board's settings cannot be compared with your file; "
                            "run with --yes to write your file's settings over them"
                        )
                    a = ask("Write your file's settings over the board's? [y/N]", False, "n")
                    if not a.lower().startswith("y"):
                        raise ProvisionError("not written; the board is unchanged")
            elif not args.no_flash:
                assert flasher is not None
                try:
                    board = nvs_read(read_nvs(offset, size, args.port, flasher, Path(tmp) / "current.bin"))
                except ProvisionError:
                    if not args.yes:
                        raise
                    print("provision: could not read the board; --yes: writing without comparing")
                    board = {}
                found = board.get(NAMESPACE, {}).get(ADMIN_NVS_KEY)
                if ADMIN_KEY in values:
                    admin_fate = "set"
                elif args.reset_admin_password:
                    admin_fate = "reset"
                    print("provision: web UI admin password: not kept; it is the default until changed")
                elif isinstance(found, str) and is_admin_record(found):
                    admin, admin_fate = found, "kept"
                    print("provision: web UI admin password: kept (read from the board)")
                else:
                    admin_fate = "reset"
                    print("provision: web UI admin password: none on the board; it is the default until changed")
                missing, changed = settings_diff(board, rows_to_entries(nvs_rows(values, clients)), admin_fate)
                confirm_discard(missing, changed, args.yes)
            elif ADMIN_KEY not in values:
                print("provision: web UI admin password: not kept; it is the default until changed")
            image = build_image(values, clients, Path(tmp), size, admin, nvs_key)
            if args.no_flash:
                if args.out:
                    shutil.copyfile(image, args.out)
                    os.chmod(args.out, 0o600)
                    print(f"provision: image written to {args.out} (contains secrets; delete it when done)")
                return 0
            assert flasher is not None
            print(f"provision: writing NVS image ({size // 1024} KiB) at {offset:#x} with {flasher}")
            flash_image(image, offset, args.port, flasher, no_stub=nvs_key is not None,
                        nvs_encrypted=nvs_key is not None)
        if nvs_key is None:
            print("provision: done. NVS is not encrypted: anyone with the board can read these values.")
        else:
            print("provision: done. The settings are encrypted (readable only with the board's NVS keys).")
        return 0
    except ProvisionError as e:
        print(f"provision: error: {e}", file=sys.stderr)
        return 1
    except (KeyboardInterrupt, EOFError):
        print("\nprovision: cancelled", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
