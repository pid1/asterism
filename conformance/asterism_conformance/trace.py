"""Structured frame trace (JSON lines) and a minimal pcap writer.

The pcap writer wraps each UDP payload in synthetic Ethernet/IPv4/UDP headers
(classic libpcap format, LINKTYPE_ETHERNET) so captures open in Wireshark.
Wireshark dissects IAX2 on UDP 4569 by default; for other ports use
"Decode As... > UDP port > IAX2".
"""

from __future__ import annotations

import ipaddress
import json
import struct
import time
from pathlib import Path
from typing import Any

from .iax2 import describe_datagram

Addr = tuple[str, int]


def _ipv4_bytes(host: str) -> bytes:
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        return b"\x00\x00\x00\x00"
    if isinstance(ip, ipaddress.IPv6Address):
        mapped = ip.ipv4_mapped
        return mapped.packed if mapped else b"\x00\x00\x00\x00"
    return ip.packed


def _checksum(data: bytes) -> int:
    if len(data) % 2:
        data += b"\x00"
    s = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


class PcapWriter:
    MAGIC = 0xA1B2C3D4
    LINKTYPE_ETHERNET = 1

    def __init__(self, path: str | Path):
        self.path = Path(path)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._f = open(self.path, "wb")
        self._f.write(struct.pack("<IHHiIII", self.MAGIC, 2, 4, 0, 0, 65535, self.LINKTYPE_ETHERNET))
        self._ip_id = 0

    def write(self, src: Addr, dst: Addr, payload: bytes, t: float | None = None) -> None:
        if self._f.closed:
            return
        t = time.time() if t is None else t
        src_ip, dst_ip = _ipv4_bytes(src[0]), _ipv4_bytes(dst[0])
        udp_len = 8 + len(payload)
        udp = struct.pack("!HHHH", src[1], dst[1], udp_len, 0) + payload  # checksum 0 = none (IPv4)
        self._ip_id = (self._ip_id + 1) & 0xFFFF
        ip_hdr = struct.pack(
            "!BBHHHBBH4s4s", 0x45, 0, 20 + udp_len, self._ip_id, 0x4000, 64, 17, 0, src_ip, dst_ip
        )
        ip_hdr = ip_hdr[:10] + struct.pack("!H", _checksum(ip_hdr)) + ip_hdr[12:]
        eth = b"\x02\x00\x00\x00\x00" + dst_ip[3:] + b"\x02\x00\x00\x00\x00" + src_ip[3:] + b"\x08\x00"
        pkt = eth + ip_hdr + udp
        sec = int(t)
        usec = int((t - sec) * 1_000_000)
        self._f.write(struct.pack("<IIII", sec, usec, len(pkt), len(pkt)) + pkt)

    def flush(self) -> None:
        if not self._f.closed:
            self._f.flush()

    def close(self) -> None:
        if not self._f.closed:
            self._f.close()


def read_pcap(path: str | Path) -> list[tuple[float, Addr, Addr, bytes]]:
    """Read back a pcap written by PcapWriter (used by self-tests)."""
    data = Path(path).read_bytes()
    magic, _vmaj, _vmin, _tz, _sig, _snap, link = struct.unpack_from("<IHHiIII", data, 0)
    if magic != PcapWriter.MAGIC or link != PcapWriter.LINKTYPE_ETHERNET:
        raise ValueError("not a PcapWriter file")
    out = []
    off = 24
    while off + 16 <= len(data):
        sec, usec, incl, _orig = struct.unpack_from("<IIII", data, off)
        off += 16
        pkt = data[off : off + incl]
        off += incl
        ip = pkt[14:34]
        src_ip = str(ipaddress.IPv4Address(ip[12:16]))
        dst_ip = str(ipaddress.IPv4Address(ip[16:20]))
        sport, dport, ulen, _ = struct.unpack_from("!HHHH", pkt, 34)
        out.append((sec + usec / 1e6, (src_ip, sport), (dst_ip, dport), pkt[42 : 34 + ulen]))
    return out


class Trace:
    """Collects every sent/received datagram and harness events.

    Records are kept in memory (``self.records``) and optionally streamed to a
    JSON-lines file and a pcap file.
    """

    def __init__(
        self,
        jsonl_path: str | Path | None = None,
        pcap_path: str | Path | None = None,
        *,
        name: str = "",
        keep: bool = True,
    ):
        self.name = name
        self.jsonl_path = Path(jsonl_path) if jsonl_path else None
        self.pcap_path = Path(pcap_path) if pcap_path else None
        self._jf = None
        if self.jsonl_path:
            self.jsonl_path.parent.mkdir(parents=True, exist_ok=True)
            self._jf = open(self.jsonl_path, "w", encoding="utf-8")
        self._pcap = PcapWriter(self.pcap_path) if self.pcap_path else None
        self.keep = keep
        self.records: list[dict[str, Any]] = []
        self.t0 = time.monotonic()

    def _emit(self, rec: dict[str, Any]) -> None:
        if self.keep:
            self.records.append(rec)
        if self._jf and not self._jf.closed:
            self._jf.write(json.dumps(rec, separators=(",", ":")) + "\n")

    def frame(
        self,
        direction: str,
        local: Addr,
        remote: Addr,
        data: bytes,
        *,
        dropped: bool = False,
        peer: str = "",
    ) -> None:
        now = time.time()
        rec: dict[str, Any] = {
            "t": round(time.monotonic() - self.t0, 6),
            "wall": now,
            "ev": "frame",
            "dir": direction,
            "peer": peer,
            "local": f"{local[0]}:{local[1]}",
            "remote": f"{remote[0]}:{remote[1]}",
            "bytes": len(data),
        }
        if dropped:
            rec["dropped"] = True
        rec.update(describe_datagram(data))
        self._emit(rec)
        if self._pcap and not dropped:
            if direction == "tx":
                self._pcap.write(local, remote, data, now)
            else:
                self._pcap.write(remote, local, data, now)

    def event(self, kind: str, **fields: Any) -> None:
        rec = {"t": round(time.monotonic() - self.t0, 6), "wall": time.time(), "ev": kind}
        rec.update({k: _jsonable(v) for k, v in fields.items()})
        self._emit(rec)

    # convenience for assertions ---------------------------------------------
    def frames(self, direction: str | None = None, **match: Any) -> list[dict]:
        out = []
        for r in self.records:
            if r.get("ev") != "frame":
                continue
            if direction and r.get("dir") != direction:
                continue
            if all(r.get(k) == v for k, v in match.items()):
                out.append(r)
        return out

    def flush(self) -> None:
        if self._jf and not self._jf.closed:
            self._jf.flush()
        if self._pcap:
            self._pcap.flush()

    def close(self) -> None:
        if self._jf and not self._jf.closed:
            self._jf.close()
        if self._pcap:
            self._pcap.close()


def _jsonable(v: Any) -> Any:
    if isinstance(v, bytes):
        return v.hex()
    if isinstance(v, (str, int, float, bool)) or v is None:
        return v
    if isinstance(v, (list, tuple)):
        return [_jsonable(x) for x in v]
    if isinstance(v, dict):
        return {str(k): _jsonable(x) for k, x in v.items()}
    return str(v)
