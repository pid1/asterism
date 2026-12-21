"""A local fake receiver for statpost, the node status report app_rpt sends to
the AllStarLink stats service. It runs on 127.0.0.1 only: the reference VM
reaches it as 10.0.2.2 (QEMU user networking), and the managed asterism-host
of scenario STP-01 is pointed at it. Nothing here contacts the real service.

It records every request exactly as it arrived (request line, headers in
order, body) and answers ``200 OK`` with a short text body, or, with
``status``, any other code. Statpost carries no secret (see
docs/conformance.md#statpost), so the records are kept whole.

Also a small command line for ``reference/asl3/capture statpost``:

    python3 -m asterism_conformance.statpost_receiver --port 4680 --out requests.jsonl

writes one JSON object per request to ``--out`` (flushed at once) until it is
stopped with SIGTERM or SIGINT.
"""

from __future__ import annotations

import argparse
import json
import signal
import socket
import socketserver
import threading
import time
from dataclasses import dataclass, field
from urllib.parse import parse_qsl, urlsplit

#: Longest request head (request line and headers) accepted.
MAX_HEAD = 16 * 1024
#: Longest body read.
MAX_BODY = 64 * 1024


@dataclass
class Received:
    """One request as it arrived."""

    t: float  # time.time() when the head was complete
    peer: str  # "ip:port" of the client
    method: str
    target: str  # request target, path and query exactly as sent
    version: str
    headers: list[tuple[str, str]]  # in order, names as sent
    body: bytes

    @property
    def path(self) -> str:
        return urlsplit(self.target).path

    @property
    def query(self) -> str:
        return urlsplit(self.target).query

    def params(self) -> list[tuple[str, str]]:
        """Query parameters in order (``+`` and ``%xx`` decoded, blanks kept)."""
        return parse_qsl(self.query, keep_blank_values=True)

    def header(self, name: str) -> str | None:
        for k, v in self.headers:
            if k.lower() == name.lower():
                return v
        return None

    def as_dict(self) -> dict:
        return {"t": round(self.t, 3), "peer": self.peer, "method": self.method, "target": self.target,
                "version": self.version, "headers": [list(h) for h in self.headers],
                "body": self.body.decode("latin-1")}


def parse_head(head: bytes) -> tuple[str, str, str, list[tuple[str, str]]]:
    """Request line and headers of an HTTP/1.x request head (without the
    blank line)."""
    lines = head.decode("latin-1").split("\r\n")
    method, target, version = lines[0].split(" ", 2)
    headers = []
    for line in lines[1:]:
        if not line:
            continue
        k, _, v = line.partition(":")
        headers.append((k, v.strip()))
    return method, target, version, headers


class _Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


@dataclass
class StatpostReceiver:
    """The receiver on 127.0.0.1. ``url`` (``http://127.0.0.1:<port>/uhandler``)
    is what a node on the host is given."""

    port: int = 0
    status: int = 200
    path: str = "/uhandler"
    on_request: object = None  # callable(Received), e.g. to write a log line
    requests: list[Received] = field(default_factory=list)

    def __post_init__(self) -> None:
        self._lock = threading.Lock()
        self._server: _Server | None = None

    def start(self) -> "StatpostReceiver":
        rx = self

        class Handler(socketserver.BaseRequestHandler):
            def handle(self) -> None:
                rx._handle(self.request, self.client_address)

        srv = _Server(("127.0.0.1", self.port), Handler)
        self._server = srv
        self.port = srv.server_address[1]
        threading.Thread(target=srv.serve_forever, kwargs={"poll_interval": 0.05},
                         name="statpost-rx", daemon=True).start()
        return self

    def close(self) -> None:
        srv, self._server = self._server, None
        if srv is not None:
            srv.shutdown()
            srv.server_close()

    def __enter__(self) -> "StatpostReceiver":
        return self.start()

    def __exit__(self, *exc) -> None:
        self.close()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}{self.path}"

    def received(self) -> list[Received]:
        with self._lock:
            return list(self.requests)

    def _handle(self, sock: socket.socket, addr) -> None:
        sock.settimeout(5)
        buf = b""
        try:
            while b"\r\n\r\n" not in buf:
                chunk = sock.recv(4096)
                if not chunk:
                    return
                buf += chunk
                if len(buf) > MAX_HEAD:
                    return
            head, _, rest = buf.partition(b"\r\n\r\n")
            t = time.time()
            method, target, version, headers = parse_head(head)
            n = 0
            for k, v in headers:
                if k.lower() == "content-length" and v.isdigit():
                    n = min(int(v), MAX_BODY)
            body = rest
            while len(body) < n:
                chunk = sock.recv(4096)
                if not chunk:
                    break
                body += chunk
            rec = Received(t=t, peer=f"{addr[0]}:{addr[1]}", method=method, target=target, version=version,
                           headers=headers, body=body[:n])
            with self._lock:
                self.requests.append(rec)
            if callable(self.on_request):
                self.on_request(rec)
            text = b"OK\n" if 200 <= self.status < 300 else b"error\n"
            reason = {200: "OK", 403: "Forbidden", 500: "Internal Server Error"}.get(self.status, "Status")
            sock.sendall(f"HTTP/1.1 {self.status} {reason}\r\nContent-Type: text/plain\r\n"
                         f"Content-Length: {len(text)}\r\nConnection: close\r\n\r\n".encode() + text)
        except (OSError, ValueError):
            return


def main() -> None:
    ap = argparse.ArgumentParser(description="Local fake statpost receiver (127.0.0.1 only)")
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--out", required=True, help="JSON lines file, one request per line")
    a = ap.parse_args()
    out = open(a.out, "a", encoding="utf-8")

    def write(rec: Received) -> None:
        out.write(json.dumps(rec.as_dict()) + "\n")
        out.flush()

    rx = StatpostReceiver(port=a.port, on_request=write).start()
    stop = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    signal.signal(signal.SIGINT, lambda *_: stop.set())
    print(f"statpost receiver on {rx.url}", flush=True)
    stop.wait()
    rx.close()
    out.close()


if __name__ == "__main__":
    main()
