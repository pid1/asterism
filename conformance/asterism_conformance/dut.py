"""Drivers for scenarios that need more than a socket: a managed
``asterism-host`` DUT (spawned with ``--control``) and the ASL3 reference
peer VM (driven over ``reference/asl3/ssh``).

Both are optional; scenarios skip when they are not available:

  ASTERISM_HOST_BIN  path to the asterism-host binary (managed-DUT scenarios
                     skip when unset)
  ASTERISM_DUT_PORT  UDP port for the managed DUT (default 4570, where the
                     ASL3 VM expects node 1997)
  ASTERISM_ASL3      host:port of the ASL3 reference peer (e.g.
                     127.0.0.1:4569); VM scenarios skip when unset or when the
                     VM does not answer over SSH
  ASTERISM_ASL3_SSH  the VM's ssh wrapper (default: reference/asl3/ssh in this
                     repository)

The managed DUT is always node 1997 (the number the VM maps to the Mac) and
only ever links to the VM's private nodes 1998 and 1999 or to scripted peers.
"""

from __future__ import annotations

import asyncio
import json
import os
import queue
import re
import shlex
import shutil
import subprocess
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DUT_NODE = "1997"
ASL3_NODES = ("1998", "1999")
# Made-up credentials for the managed DUT only (never valid anywhere else).
LINK_CLIENT = ("conformance-client", "conformance-only-secret-not-real-0001")
LINK_CLIENT_NOCMD = ("conformance-listener", "conformance-only-secret-not-real-0002")


# ---------------------------------------------------------------------------
# Managed asterism-host
# ---------------------------------------------------------------------------


@dataclass
class DutConfig:
    """What goes into the DUT's TOML file."""

    port: int = 4570
    node: str = DUT_NODE
    auth: list[str] = field(default_factory=lambda: ["asl-node", "iaxclient"])
    nodes: dict[str, str] = field(default_factory=dict)
    clients: list[tuple[str, str, bool]] = field(default_factory=list)  # (user, secret, may_command)
    max_legs: int = 8
    enforce_source_ip: bool = True
    allow_same_nat: bool = True
    public_ip: str | None = None  # [asl_node] public_ip: the DUT's own "public" address
    bind: str = "127.0.0.1"
    #: [registration_mock]: {"url": ..., "password": ..., "timeout_ms": ..., ...}. The host then
    #: registers with a local mock (regmock.py); ``insecure_plain_http = true`` is added here.
    registration_mock: dict | None = None
    #: [statpost]: {"url": "http://127.0.0.1:<port>/uhandler", "interval_secs": 30}. The host
    #: then reports its status to a local receiver (statpost_receiver.py) while registered.
    statpost: dict | None = None
    # [announce]. Off here unless a scenario turns it on (asterism-host's own
    # default is on): link and bridge scenarios count the audio each leg
    # receives, and an announcement is audio. The ANN scenarios test it.
    announce: bool = False
    announce_audience: str = "local"
    #: [radio]: a simulated radio port, e.g. {"callsign": "N0CALL", "timeout_ms": 180000}
    #: (host-only settings; see docs/configuration.md). None: no radio.
    radio: dict | None = None
    #: Start with --sim-clock: time moves only on ``advance`` (DutHost.advance).
    sim_clock: bool = False

    def toml(self) -> str:
        auth = ", ".join(json.dumps(a) for a in self.auth)
        lines = [
            f"bind = {json.dumps(self.bind)}",
            f"port = {self.port}",
            f"node = {self.node}",
            f"max_legs = {self.max_legs}",
            f"auth = [{auth}]",
            "[nodes]",
            *(f'{n} = "{a}"' for n, a in self.nodes.items()),
            "[asl_node]",
            f"enforce_source_ip = {'true' if self.enforce_source_ip else 'false'}",
            f"allow_same_nat = {'true' if self.allow_same_nat else 'false'}",
            *([f"public_ip = {json.dumps(self.public_ip)}"] if self.public_ip else []),
            "[announce]",
            f"enabled = {'true' if self.announce else 'false'}",
            f"audience = {json.dumps(self.announce_audience)}",
        ]
        for user, secret, may in self.clients:
            lines += ["[[client]]", f"username = {json.dumps(user)}", f"secret = {json.dumps(secret)}",
                      f"may_command = {'true' if may else 'false'}"]
        if self.radio is not None:
            lines += ["[radio]", *(f"{k} = {json.dumps(v)}" for k, v in self.radio.items())]
        if self.statpost is not None:
            lines += ["[statpost]", *(f"{k} = {json.dumps(v)}" for k, v in self.statpost.items())]
        if self.registration_mock:
            lines += ["[registration_mock]", "insecure_plain_http = true",
                      *(f"{k} = {json.dumps(v)}" for k, v in self.registration_mock.items())]
        return "\n".join(lines) + "\n"


class DutHost:
    """An ``asterism-host --control --pcap`` process.

    ``cmd()`` writes one control line; replies and events are collected from
    stdout. ``status()`` returns the parsed ``status`` JSON.
    """

    def __init__(self, binary: str, cfg: DutConfig, workdir: Path, name: str = "dut"):
        self.binary = binary
        self.cfg = cfg
        workdir.mkdir(parents=True, exist_ok=True)
        # A config with a node password (even a fake one) stays out of the
        # report directory, which CI uploads: it goes in a private temporary
        # directory that stop() removes.
        self._private_dir = Path(tempfile.mkdtemp(prefix="asterism-dut-")) if cfg.registration_mock else None
        self.config_path = (self._private_dir or workdir) / f"{name}.toml"
        self.pcap_path = workdir / f"{name}.pcap"
        self.log_path = workdir / f"{name}.log"
        self.config_path.write_text(cfg.toml())
        self.lines: list[str] = []
        self._q: queue.Queue[str] = queue.Queue()
        self.proc: subprocess.Popen | None = None

    @property
    def addr(self) -> tuple[str, int]:
        return ("127.0.0.1", self.cfg.port)

    def start(self) -> "DutHost":
        log = open(self.log_path, "w")
        args = [self.binary, "--config", str(self.config_path), "--control", "--pcap", str(self.pcap_path)]
        if self.cfg.sim_clock:
            args.append("--sim-clock")
        self.proc = subprocess.Popen(
            args,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True, bufsize=1,
        )
        threading.Thread(target=self._reader, daemon=True).start()
        # Ready once it answers a status request.
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"asterism-host exited: {self.log_path.read_text()[-2000:]}")
            try:
                self.status_sync(timeout=0.5)
                return self
            except TimeoutError:
                continue
        raise RuntimeError("asterism-host did not answer on its control interface")

    def _reader(self) -> None:
        assert self.proc and self.proc.stdout
        for line in self.proc.stdout:
            line = line.rstrip("\n")
            self.lines.append(line)
            self._q.put(line)

    def cmd(self, line: str) -> None:
        assert self.proc and self.proc.stdin
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()

    def status_sync(self, timeout: float = 3.0) -> dict:
        n = len(self.lines)
        self.cmd("status")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for line in self.lines[n:]:
                if line.startswith("status "):
                    return json.loads(line[len("status "):])
            time.sleep(0.02)
        raise TimeoutError("no status reply")

    def request_sync(self, line: str, reply: str, timeout: float = 10.0) -> str:
        """Sends ``line`` and returns the first later output line matching the
        regex ``reply`` (or an ``error`` line, raised as AssertionError)."""
        n = len(self.lines)
        self.cmd(line)
        rx = re.compile(reply)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for got in self.lines[n:]:
                if rx.search(got):
                    return got
                if got.startswith("error "):
                    raise AssertionError(f"{line!r}: {got}")
            time.sleep(0.01)
        raise TimeoutError(f"no reply to {line!r}")

    async def request(self, line: str, reply: str, timeout: float = 10.0) -> str:
        return await asyncio.to_thread(self.request_sync, line, reply, timeout)

    async def advance(self, ms: int, timeout: float = 300.0) -> int:
        """Moves a --sim-clock DUT's clock on by ``ms``; returns its new time."""
        got = await self.request(f"advance {ms}", r"^ok advance \d+", timeout)
        return int(got.split()[2])

    async def radio_status(self) -> dict:
        got = await self.request("radio status", r"^radio \{")
        return json.loads(got[len("radio "):])

    async def status(self) -> dict:
        return await asyncio.to_thread(self.status_sync)

    async def wait_status(self, pred, timeout: float) -> dict:
        """Polls ``status`` until ``pred(status)`` is true; returns the last status."""
        deadline = asyncio.get_running_loop().time() + timeout
        st = await self.status()
        while not pred(st):
            if asyncio.get_running_loop().time() > deadline:
                return st
            await asyncio.sleep(0.2)
            st = await self.status()
        return st

    async def wait_line(self, pattern: str, timeout: float, start: int = 0) -> str | None:
        rx = re.compile(pattern)
        deadline = asyncio.get_running_loop().time() + timeout
        while True:
            for line in self.lines[start:]:
                if rx.search(line):
                    return line
            if asyncio.get_running_loop().time() > deadline:
                return None
            await asyncio.sleep(0.05)

    def stop(self) -> None:
        try:
            self._stop()
        finally:
            if self._private_dir is not None:
                shutil.rmtree(self._private_dir, ignore_errors=True)
                self._private_dir = None

    def _stop(self) -> None:
        if not self.proc:
            return
        if self.proc.poll() is None:
            try:
                # Leave ASL3 clean: drop links with !!DISCONNECT!! first, or
                # app_rpt keeps trying to reconnect to node 1997.
                self.cmd("disconnect-all")
                time.sleep(0.8)
                self.cmd("quit")
                self.proc.wait(timeout=3)
            except (BrokenPipeError, subprocess.TimeoutExpired, OSError):
                self.proc.kill()
                self.proc.wait()
        self.proc = None


def node_legs(status: dict, node: str, *, up_only: bool = True) -> list[dict]:
    """Legs whose link id is ``node``."""
    return [leg for leg in status.get("legs", []) if leg.get("id") == node]


# ---------------------------------------------------------------------------
# ASL3 reference peer
# ---------------------------------------------------------------------------


class Asl3:
    """The ASL3 VM's CLI over ``reference/asl3/ssh`` (read and drive only
    private nodes 1998 and 1999)."""

    def __init__(self, target: tuple[str, int], ssh: str | None = None):
        self.target = target
        self.ssh = ssh or os.environ.get("ASTERISM_ASL3_SSH") or str(REPO / "reference" / "asl3" / "ssh")

    def available(self) -> tuple[bool, str]:
        if not Path(self.ssh).exists():
            return False, f"{self.ssh} not found"
        try:
            out = subprocess.run([self.ssh, "sudo asterisk -rx 'core show version'"],
                                 capture_output=True, text=True, timeout=20)
        except (OSError, subprocess.TimeoutExpired) as e:
            return False, f"ASL3 VM not reachable: {e}"
        if out.returncode != 0 or "Asterisk" not in out.stdout:
            return False, f"ASL3 VM not running ({out.stderr.strip()[:200] or out.stdout.strip()[:200]})"
        return True, out.stdout.strip().splitlines()[0]

    def rx_sync(self, command: str, timeout: float = 20) -> str:
        if re.search(r"\*[123]\d+", command):
            m = re.findall(r"\*[123](\d+)", command)
            assert all(n in ("1996", "1997", "1998", "1999") for n in m), f"refusing non-private node in {command!r}"
        out = subprocess.run([self.ssh, f"sudo asterisk -rx {shlex.quote(command)}"],
                             capture_output=True, text=True, timeout=timeout)
        return out.stdout

    async def rx(self, command: str) -> str:
        return await asyncio.to_thread(self.rx_sync, command)

    async def rpt_nodes(self, node: str) -> list[str]:
        """Entries of ``rpt nodes <node>`` (e.g. ["T1997", "T1999"]); [] for <NONE>."""
        out = await self.rx(f"rpt nodes {node}")
        entries: list[str] = []
        for line in out.splitlines():
            line = line.strip()
            if not line or "CONNECTED NODES" in line or line == "<NONE>":
                continue
            entries += [e.strip() for e in line.split(",") if e.strip()]
        return entries

    async def wait_nodes(self, node: str, pred, timeout: float) -> list[str]:
        deadline = asyncio.get_running_loop().time() + timeout
        nodes = await self.rpt_nodes(node)
        while not pred(nodes) and asyncio.get_running_loop().time() < deadline:
            await asyncio.sleep(0.5)
            nodes = await self.rpt_nodes(node)
        return nodes

    async def fun(self, node: str, digits: str) -> None:
        await self.rx(f"rpt fun {node} {digits}")

    async def unlink_all(self) -> None:
        """Drops every link of 1998 and 1999 that exists (to the DUT and to
        each other) and waits until both list none.

        Only links that are listed get a ``*1`` command: app_rpt runs
        ``rpt fun`` asynchronously, so a blanket ``*11997`` can still be
        queued when the next scenario links, and then drops that link."""
        for _ in range(3):
            pending = False
            for n in ASL3_NODES:
                for entry in await self.rpt_nodes(n):
                    other = entry[1:] if entry[:1] in "TRC" else entry
                    if other in ("1997", "1998", "1999") and other != n:
                        await self.fun(n, f"*1{other}")
                        pending = True
            if not pending:
                return
            await self.wait_nodes("1998", lambda v: not v, 8)
            await self.wait_nodes("1999", lambda v: not v, 8)
            await asyncio.sleep(1.0)

    async def playback(self, node: str, sound: str = "rpt/goodafternoon") -> None:
        await self.rx(f"rpt playback {node} {sound}")

    # One codec only (COD-01 ADPCM, COD-02 GSM): comment out every other
    # active `allow = ulaw|adpcm|gsm` in iax.conf ([general], [radio] and the
    # client templates) with the marker `;<codec>-only`. `restore_codecs`
    # undoes it; `up` also starts again from the packaged file.
    _CODECS = ("ulaw", "adpcm", "gsm")
    _CODEC_OFF = r"s/^;(adpcm|gsm)-only allow = /allow = /"
    TONE_SOUND = "asl3ref-tone1k"

    def _iax_conf_sync(self, expr: str, timeout: float = 30) -> None:
        cmd = (f"sudo sed -i -E {shlex.quote(expr)} /etc/asterisk/iax.conf"
               " && sudo asterisk -rx 'iax2 reload' >/dev/null")
        out = subprocess.run([self.ssh, cmd], capture_output=True, text=True, timeout=timeout)
        assert out.returncode == 0, f"iax.conf edit failed: {out.stderr.strip()[:200]}"

    async def codec_only(self, codec: str) -> None:
        """Limits ASL3's IAX2 codecs to ``codec`` ("adpcm" or "gsm")."""
        assert codec in self._CODECS[1:], codec
        others = "|".join(c for c in self._CODECS if c != codec)
        await asyncio.to_thread(self._iax_conf_sync,
                                rf"s/^allow = ({others})/;{codec}-only allow = \1/")

    async def adpcm_only(self) -> None:
        """Limits ASL3's IAX2 codecs to ADPCM (format 0x20)."""
        await self.codec_only("adpcm")

    async def gsm_only(self) -> None:
        """Limits ASL3's IAX2 codecs to GSM (format 0x2)."""
        await self.codec_only("gsm")

    def _restore_sync(self, timeout: float = 30) -> None:
        cmd = ("if sudo grep -qE '^;(adpcm|gsm)-only' /etc/asterisk/iax.conf; then "
               f"sudo sed -i -E {shlex.quote(self._CODEC_OFF)} /etc/asterisk/iax.conf"
               " && sudo asterisk -rx 'iax2 reload' >/dev/null; fi")
        out = subprocess.run([self.ssh, cmd], capture_output=True, text=True, timeout=timeout)
        assert out.returncode == 0, f"iax.conf restore failed: {out.stderr.strip()[:200]}"

    async def restore_codecs(self) -> None:
        """Undoes :meth:`codec_only`; does nothing (no reload) when it was
        not applied. The ``asl3`` fixture runs it before every scenario."""
        await asyncio.to_thread(self._restore_sync)

    def _write_tone_sync(self, timeout: float = 30) -> None:
        # 1 kHz, peak 8000, 3 s, as raw 8 kHz 16-bit (.sln), from integers.
        script = (
            "import struct; t = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657]; "
            f"open('/usr/share/asterisk/sounds/en/{self.TONE_SOUND}.sln', 'wb')"
            ".write(struct.pack('<24000h', *[t[i % 8] for i in range(24000)]))"
        )
        out = subprocess.run([self.ssh, f"sudo python3 -c {shlex.quote(script)}"],
                             capture_output=True, text=True, timeout=timeout)
        assert out.returncode == 0, f"writing the test tone failed: {out.stderr.strip()[:200]}"

    async def write_test_tone(self) -> str:
        """Installs a 3 s 1 kHz test tone in the VM; returns its sound name
        for :meth:`playback`."""
        await asyncio.to_thread(self._write_tone_sync)
        return self.TONE_SOUND

    def node_state_sync(self, timeout: float = 20) -> dict[str, dict[str, str]]:
        """``rpt show variables`` for 1998 and 1999 in one SSH round trip:
        {"1998": {"RPT_TXKEYED": "0", "RPT_NUMLINKS": "0", ...}, ...}."""
        script = "; ".join(f"echo '== {n}'; sudo asterisk -rx 'rpt show variables {n}'" for n in ASL3_NODES)
        out = subprocess.run([self.ssh, script], capture_output=True, text=True, timeout=timeout).stdout
        state: dict[str, dict[str, str]] = {}
        cur: dict[str, str] | None = None
        for line in out.splitlines():
            line = line.strip()
            if line.startswith("== "):
                cur = state.setdefault(line[3:], {})
            elif cur is not None and "=" in line and line.startswith("RPT_"):
                k, _, v = line.partition("=")
                cur[k] = v
        return state

    @staticmethod
    def _busy(state: dict[str, dict[str, str]]) -> list[str]:
        """Why the reference nodes are not idle (empty when they are)."""
        why = []
        for n in ASL3_NODES:
            v = state.get(n)
            if v is None:
                why.append(f"{n}: no state")
                continue
            for key, label in (("RPT_TXKEYED", "transmitting"), ("RPT_RXKEYED", "receiving"),
                               ("RPT_NUMLINKS", "linked")):
                if v.get(key, "0") not in ("", "0"):
                    why.append(f"{n}: {label} ({key}={v[key]})")
        return why

    async def wait_idle(self, quiet_s: float = 3.0, timeout: float = 240.0) -> tuple[bool, float, list[str]]:
        """Waits until neither 1998 nor 1999 transmits, receives or has a link
        for ``quiet_s`` in a row. Returns (idle, seconds waited, last reasons).

        app_rpt queues a spoken announcement for every link change ("node
        1998 connected to node 1997", "remote disconnected"; about 10 to 14 s
        each) and plays them one after another, keeping its transmitter keyed
        and streaming to its links meanwhile. Scenarios change links faster
        than that, so without this wait the queue grows across the suite and
        a later scenario's audio waits behind minutes of announcements (see
        docs/conformance.md and issue #6). The default timeout is above the
        hub's 180 s time-out timer."""
        loop = asyncio.get_running_loop()
        start = loop.time()
        since: float | None = None
        why: list[str] = ["not polled"]
        while True:
            why = self._busy(await asyncio.to_thread(self.node_state_sync))
            now = loop.time()
            if why:
                since = None
            elif since is None:
                since = now
            if since is not None and now - since >= quiet_s:
                return True, round(now - start, 1), []
            if now - start > timeout:
                return False, round(now - start, 1), why
            await asyncio.sleep(0.5)


# ---------------------------------------------------------------------------
# pcap reading (the DUT's own --pcap: LINKTYPE_RAW, IPv4/UDP)
# ---------------------------------------------------------------------------


def read_pcap(path: Path) -> list[tuple[float, tuple[str, int], tuple[str, int], bytes]]:
    """(time, src, dst, udp payload) for every packet of a LINKTYPE_RAW or
    Ethernet pcap written by asterism-host or trace.py."""
    import struct

    data = Path(path).read_bytes()
    if len(data) < 24:
        return []
    magic = struct.unpack("<I", data[:4])[0]
    endian = "<" if magic == 0xA1B2C3D4 else ">"
    linktype = struct.unpack(endian + "I", data[20:24])[0]
    off = 24
    out = []
    while off + 16 <= len(data):
        sec, usec, incl, _orig = struct.unpack(endian + "IIII", data[off:off + 16])
        off += 16
        pkt = data[off:off + incl]
        off += incl
        if linktype == 1:  # Ethernet
            pkt = pkt[14:]
        if len(pkt) < 28 or pkt[0] >> 4 != 4:
            continue
        ihl = (pkt[0] & 0x0F) * 4
        src = ".".join(str(b) for b in pkt[12:16])
        dst = ".".join(str(b) for b in pkt[16:20])
        sport, dport, ulen = struct.unpack(">HHH", pkt[ihl:ihl + 6])
        out.append((sec + usec / 1e6, (src, sport), (dst, dport), pkt[ihl + 8:ihl + ulen]))
    return out
