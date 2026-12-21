#!/usr/bin/env python3
"""Control an Asterism node over the local network, from a script or an agent.

It uses the node's web UI (port 80), so it needs what a browser needs: the
node reachable on this network and its admin password. Python 3.9 or newer,
no packages.

  nodectl login 192.168.1.20         once, by a person: asks for the password
  nodectl status                     registration and links (no login needed)
  nodectl monitor 654321             link, listen only: nothing is sent to it
  nodectl transceive 654321          link, two-way: others can hear this node
  nodectl unlink 654321              drop one link
  nodectl unlink --all               drop every node link
  nodectl settings                   show the settings (never a secret)
  nodectl set announce=false         change settings; applies after a restart
  nodectl restart                    restart the node and wait for it
  nodectl logout                     forget the saved password

Global options: --host ADDRESS (default: the one node logged in to, or
$ASTERISM_HOST), --json (one JSON object on stdout).

The admin password never goes on the command line and is never printed.
`login` asks for it with a hidden prompt, checks it, and saves it in
~/.config/asterism/nodes.json (mode 600). $ASTERISM_ADMIN_PASSWORD, if set, is
used instead. The web UI is plain HTTP, so the password is sent only to an
address on a private network.

Exit status: 0 done; 1 the node refused or the command failed; 2 wrong usage;
3 the node could not be reached; 4 no password, or a wrong one.
"""

from __future__ import annotations

import argparse
import getpass
import http.client
import http.cookies
import ipaddress
import json
import os
import re
import socket
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any, Optional

DEFAULT_PASSWORD = "asterism"
TIMEOUT = 15  # a login hashes for up to a second; a link lookup takes up to 7
LINK_UP_WAIT = 12
RESTART_WAIT = 90
# Where the web UI answers (crates/asterism-plugin-webui/src/lan.rs).
PRIVATE = [ipaddress.ip_network(n) for n in (
    "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16",
    "127.0.0.0/8", "fc00::/7", "fe80::/10", "::1/128")]


class Fail(Exception):
    """A message for the person and an exit status."""

    def __init__(self, message: str, status: int = 1):
        super().__init__(message)
        self.status = status


def config_path() -> Path:
    base = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "asterism" / "nodes.json"


def load_nodes() -> dict[str, dict[str, str]]:
    p = config_path()
    try:
        data = json.loads(p.read_text())
    except FileNotFoundError:
        return {}
    except (OSError, ValueError) as e:
        raise Fail(f"cannot read {p}: {type(e).__name__}") from None
    nodes = data.get("nodes") if isinstance(data, dict) else None
    return nodes if isinstance(nodes, dict) else {}


def save_nodes(nodes: dict[str, dict[str, str]]) -> None:
    """Replaces the file whole; it is never readable by anyone else."""
    p = config_path()
    p.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd, tmp = tempfile.mkstemp(dir=p.parent, prefix=".nodes-")  # mode 600
    try:
        with os.fdopen(fd, "w") as f:
            json.dump({"nodes": nodes}, f, indent=2)
        os.replace(tmp, p)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def split_host(host: str) -> tuple[str, int]:
    u = urllib.parse.urlsplit(host if "//" in host else f"//{host}")
    if u.scheme not in ("", "http") or not u.hostname or u.username is not None:
        raise Fail("the host must be an address or a name, such as 192.168.1.20", 2)
    try:
        return u.hostname, u.port or 80
    except ValueError:
        raise Fail("the port is not a number from 1 to 65535", 2) from None


class Node:
    """One node's web UI, as a browser would use it."""

    def __init__(self, host: str):
        self.name, self.port = split_host(host)
        self.key = self.name if self.port == 80 else f"{self.name}:{self.port}"
        self.address = self._resolve()
        self.cookies: dict[str, str] = {}
        self.csrf = ""

    def _resolve(self) -> str:
        """The address to connect to. Only a private one, and the same one
        for every request, so the password cannot be sent elsewhere."""
        try:
            found = socket.getaddrinfo(self.name, self.port, type=socket.SOCK_STREAM)
        except OSError:
            raise Fail(f"cannot find {self.name} on this network", 3) from None
        for family, _, _, _, addr in found:
            ip = ipaddress.ip_address(str(addr[0]).split("%")[0])
            if any(ip.version == n.version and ip in n for n in PRIVATE):
                return str(addr[0])
        raise Fail(f"{self.name} is not on a private network; a node answers only on its own", 2)

    def request(self, method: str, path: str, form: Optional[dict[str, str]] = None
                ) -> tuple[int, str]:
        headers = {"Host": f"[{self.name}]" if ":" in self.name else self.name}
        if self.port != 80:
            headers["Host"] += f":{self.port}"
        if self.cookies:
            headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        body = None
        if form is not None:
            body = urllib.parse.urlencode(form)
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        conn = http.client.HTTPConnection(self.address, self.port, timeout=TIMEOUT)
        try:
            conn.request(method, path, body=body, headers=headers)
            r = conn.getresponse()
            text = r.read().decode("utf-8", "replace")
            set_cookies = r.headers.get_all("Set-Cookie") or []
        except (OSError, http.client.HTTPException) as e:
            raise Fail(f"{self.key} did not answer ({type(e).__name__}); is this computer "
                       "on the node's network?", 3) from None
        finally:
            conn.close()
        for c in set_cookies:
            for k, m in http.cookies.SimpleCookie(c).items():
                if m["max-age"] == "0" or not m.value:
                    self.cookies.pop(k, None)
                else:
                    self.cookies[k] = m.value
        return r.status, text

    def status(self) -> dict[str, Any]:
        code, text = self.request("GET", "/status.json")
        if code == 404:
            raise Fail(f"{self.key} answers but has no /status.json: its firmware is older than "
                       "nodectl. Update it first (docs/updates.md)")
        if code != 200:
            raise Fail(f"{self.key} refused the status request (HTTP {code})")
        try:
            data = json.loads(text)
            data["links"], data["node"]
        except (ValueError, KeyError, TypeError):
            raise Fail(f"{self.key} does not look like an Asterism node") from None
        return data

    def login(self, password: str) -> None:
        _, page = self.request("GET", "/login")
        code, text = self.request(
            "POST", "/login", {"csrf": self._token(page), "password": password})
        if code == 429:
            raise Fail("too many wrong passwords: the node has paused logins for 10 minutes", 4)
        if code != 303:
            raise Fail("the node refused the admin password" if "Wrong password" in text
                       else f"the node refused the login (HTTP {code})", 4)
        _, page = self.request("GET", "/")
        self.csrf = self._token(page)

    def logout(self) -> None:
        if self.csrf:
            try:
                self.request("POST", "/logout", {"csrf": self.csrf})
            except Fail:
                pass  # it ends by itself
            self.csrf = ""

    def _token(self, page: str) -> str:
        m = re.search(r'name="csrf" value="([0-9a-f]+)"', page)
        if not m:
            raise Fail(f"{self.key} does not look like an Asterism node")
        return m.group(1)

    def link(self, action: str, node: str = "") -> str:
        code, text = self.request("POST", "/links.json", {
            "csrf": self.csrf, "action": action, "node": node})
        try:
            r = json.loads(text)
            ok, message = bool(r["ok"]), str(r["message"])
        except (ValueError, KeyError, TypeError):
            raise Fail("this node's firmware cannot control links from the network; "
                       "update it first (docs/updates.md)" if code == 404
                       else f"unexpected answer (HTTP {code})") from None
        if not ok:
            raise Fail(message)
        return message

    def config(self) -> dict[str, Any]:
        code, text = self.request("GET", "/config.json")
        try:
            data = json.loads(text)
            if code != 200 or not isinstance(data["settings"], dict):
                raise ValueError
        except (ValueError, KeyError, TypeError):
            raise Fail(f"could not read the settings (HTTP {code})") from None
        return data


def choose_host(args: argparse.Namespace) -> str:
    host = args.host or os.environ.get("ASTERISM_HOST")
    if host:
        return host
    nodes = load_nodes()
    if len(nodes) == 1:
        return next(iter(nodes))
    raise Fail("which node? Give --host ADDRESS" + (
        " (saved: " + ", ".join(sorted(nodes)) + ")" if nodes else
        ", or have the person run `nodectl login ADDRESS` first"), 2)


def open_session(node: Node) -> None:
    password = os.environ.get("ASTERISM_ADMIN_PASSWORD")
    if not password:
        password = load_nodes().get(node.key, {}).get("password")
    if not password:
        raise Fail(f"no admin password for {node.key}. The person runs this in their own "
                   f"terminal, not in a chat: nodectl login {node.key}", 4)
    node.login(password)


MODES = {"transceive": "two-way", "monitor": "listen only"}
KINDS = {"node-out": "node link, outgoing", "node-in": "node link, incoming",
         "client": "client", "local": "local leg"}


def print_status(s: dict[str, Any]) -> None:
    print(f"node {s['node'] or '(not set)'}: {s['registration']}"
          + (f" as {s['registered_address']}" if s.get("registered_address") else "")
          + (f" ({s['registration_error']})" if s.get("registration_error") else ""))
    print(f"Asterism {s['version']} on {s['board']}, {s['lan_address'] or 'no address'}, "
          f"IAX2 port {s['iax_port']}")
    for n in s["connecting"]:
        print(f"  {n}: connecting")
    for link in s["links"]:
        act = {(True, True): "both ways", (True, False): "receiving",
               (False, True): "sending"}.get((link["receiving"], link["sending"]), "idle")
        print(f"  {link['name']}: {KINDS.get(link['kind'], link['kind'])}, "
              f"{MODES.get(link['mode'], link['mode'])}, {act}")
    if not s["links"] and not s["connecting"]:
        print("  no links")
    startup = s.get("startup_link")
    if startup:
        print(f"startup link: {startup['node']}, {MODES.get(startup['mode'], startup['mode'])}"
              + (", stopped until the next restart" if startup["stopped"] else ""))
    if s["refusing_new"]:
        print(f"note: not taking new links: {s['maintenance'] or 'maintenance'}")
    if s["config_problems"]:
        print(f"note: {s['config_problems']} setting(s) not in use; see the web UI")
    if s.get("mesh"):
        print(f"mesh: {s['mesh']}")
    if s["restart_needed"]:
        print("note: saved settings apply after `nodectl restart`")
    if s["default_password"]:
        print("warning: the admin password is the default; link control is locked until the "
              "person changes it on the web UI's Password page")


def find_link(s: dict[str, Any], number: str) -> Optional[dict[str, Any]]:
    return next((x for x in s["links"]
                 if x["name"] == number and str(x["kind"]).startswith("node")), None)


def do_link(node: Node, mode: str, number: str) -> dict[str, Any]:
    """Links and waits until the link is up in the mode asked for."""
    current = find_link(node.status(), number)
    if current and current["mode"] == mode:
        return {"message": f"{number} is already linked, {MODES[mode]}", "link": current}
    said = node.link(mode, number)
    deadline = time.monotonic() + LINK_UP_WAIT
    while time.monotonic() < deadline:
        time.sleep(1)
        up = find_link(node.status(), number)
        if up and up["mode"] == mode:
            return {"message": f"{number} is linked, {MODES[mode]}", "link": up}
    raise Fail(f"the node said \"{said}\", but the link to {number} is not up after "
               f"{LINK_UP_WAIT} s; the other node may be down or refusing links")


def do_unlink(node: Node, number: Optional[str]) -> dict[str, Any]:
    node.link("disconnect" if number else "disconnect-all", number or "")
    deadline = time.monotonic() + LINK_UP_WAIT
    while time.monotonic() < deadline:
        time.sleep(1)
        s = node.status()
        left = [x["name"] for x in s["links"] if str(x["kind"]).startswith("node")]
        if not (number in left if number else left):
            return {"message": f"{number} is unlinked" if number else "every node link is down"}
    raise Fail("the node accepted the command, but the link is still up")


def parse_value(old: Any, name: str, text: str) -> Any:
    """`text` as the type the setting has now; a new one is text unless it
    reads as a flag or a number, as in the export."""
    if isinstance(old, bool) or (old is None and text in ("true", "false")):
        if text not in ("true", "false"):
            raise Fail(f"{name} must be true or false", 2)
        return text == "true"
    if name == "iax_port" or name.endswith("_gpio"):
        if not text.isdigit():
            raise Fail(f"{name} must be a number", 2)
        return int(text)
    return text


def do_set(node: Node, pairs: list[str]) -> dict[str, Any]:
    data = node.config()
    settings = data["settings"]
    names = []
    for pair in pairs:
        name, eq, text = pair.partition("=")
        name = name.strip()
        if not eq or not name:
            raise Fail(f"write settings as name=value, not {name!r}", 2)
        if re.search(r"pass|secret|_key$", name):
            raise Fail(f"{name} is a secret: the person sets it in the web UI or with "
                       "`provision`, never on a command line", 2)
        if name in settings and text == "":
            del settings[name]
        elif text != "":
            settings[name] = parse_value(settings.get(name), name, text.strip())
        names.append(name)
    code, page = node.request(
        "POST", "/config/import", {"csrf": node.csrf, "json": json.dumps(data)})
    if code != 200:
        why = re.search(r'<[^<>]*class="errors".*?</(?:div|p)>', page, re.S)
        text = re.sub(r"\s+", " ", re.sub(r"<[^>]+>", " ", why.group(0))).strip() if why else ""
        raise Fail(text or f"the node did not save the settings (HTTP {code})")
    return {"message": "saved " + ", ".join(names) + "; applies after `nodectl restart`",
            "restart_needed": True}


def do_restart(node: Node) -> dict[str, Any]:
    code, _ = node.request("POST", "/restart", {"csrf": node.csrf})
    if code != 200:
        raise Fail(f"the node did not restart (HTTP {code})")
    node.csrf = ""  # the session ends with the restart
    node.cookies.clear()
    started, down = time.monotonic(), False
    while time.monotonic() - started < RESTART_WAIT:
        time.sleep(2)
        try:
            s = node.status()
        except Fail as e:
            down = down or e.status == 3
            continue
        if down and s["registration"] in ("registered", "no-password", "failed"):
            return {"message": f"restarted; {s['registration']}", "status": s}
    raise Fail(f"the node is not back after {RESTART_WAIT} s" if down
               else "the node never went down; it may not have restarted")


def do_login(node: Node) -> dict[str, Any]:
    if not sys.stdin.isatty():
        raise Fail("login asks for the password on a terminal: the person runs it themselves, "
                   "so the password never goes through a chat", 4)
    s = node.status()
    password = getpass.getpass(f"Admin password for node {s['node']} at {node.key}: ")
    node.login(password)
    nodes = load_nodes()
    nodes[node.key] = {"node": s["node"] or "", "password": password}
    save_nodes(nodes)
    note = ("; it is still the default password, so change it on the web UI's Password page "
            "and log in again" if password == DEFAULT_PASSWORD else "")
    return {"message": f"logged in to node {s['node']}; saved in {config_path()}{note}"}


def main(argv: Optional[list[str]] = None) -> int:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--host", default=argparse.SUPPRESS,
                        help="the node's address, such as 192.168.1.20")
    common.add_argument("--json", action="store_true", default=argparse.SUPPRESS,
                        help="print one JSON object")
    ap = argparse.ArgumentParser(
        prog="nodectl", description=__doc__, parents=[common],
        formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True, metavar="COMMAND")

    def command(name: str, help_: str) -> argparse.ArgumentParser:
        return sub.add_parser(name, help=help_, parents=[common])

    for name, help_ in (("login", "check and save the admin password (asks on a terminal)"),
                        ("logout", "forget the saved password")):
        command(name, help_).add_argument("address", nargs="?")
    command("status", "registration and links")
    command("monitor", "link a node, listen only").add_argument("node")
    command("transceive", "link a node, two-way").add_argument("node")
    p = command("unlink", "drop a link").add_mutually_exclusive_group(required=True)
    p.add_argument("node", nargs="?")
    p.add_argument("--all", action="store_true")
    command("settings", "show the settings, without secrets")
    command("set", "change settings").add_argument("pairs", nargs="+", metavar="name=value")
    command("restart", "restart the node and wait for it")
    args = ap.parse_args(argv)
    args.host = getattr(args, "host", None) or getattr(args, "address", None)
    as_json = getattr(args, "json", False)
    number = getattr(args, "node", None)
    try:
        if number is not None and not re.fullmatch(r"[0-9]{4,6}", number):
            raise Fail("a node number is 4 to 6 digits", 2)
        if args.command == "logout":
            nodes = load_nodes()
            host, port = split_host(choose_host(args))
            key = host if port == 80 else f"{host}:{port}"
            if nodes.pop(key, None) is None:
                raise Fail(f"nothing is saved for {key}")
            save_nodes(nodes)
            result: dict[str, Any] = {"message": f"forgot {key}"}
        else:
            node = Node(choose_host(args))
            if args.command == "status":
                result = {"status": node.status()}
            elif args.command == "login":
                try:
                    result = do_login(node)
                finally:
                    node.logout()
            else:
                open_session(node)
                try:
                    if args.command in MODES:
                        result = do_link(node, args.command, number)
                    elif args.command == "unlink":
                        result = do_unlink(node, number)
                    elif args.command == "settings":
                        result = {"settings": node.config()["settings"]}
                    elif args.command == "set":
                        result = do_set(node, args.pairs)
                    else:
                        result = do_restart(node)
                finally:
                    node.logout()
    except Fail as e:
        if as_json:
            print(json.dumps({"ok": False, "message": str(e)}))
        else:
            print(f"nodectl: {e}", file=sys.stderr)
        return e.status
    except (KeyboardInterrupt, EOFError):
        print("\nnodectl: cancelled", file=sys.stderr)
        return 130
    if as_json:
        print(json.dumps({"ok": True, **result}))
        return 0
    if "message" in result:
        print(result["message"])
    elif "settings" in result:
        for k, v in result["settings"].items():
            print(f"{k} = {json.dumps(v)}")
    else:
        print_status(result["status"])
    return 0


if __name__ == "__main__":
    sys.exit(main())
