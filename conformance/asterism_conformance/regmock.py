"""A local mock of the AllStarLink HTTP registration service (scenarios
REG-01 and REG-02). It runs on 127.0.0.1 only; the harness never contacts the
real service.

The contract it follows is the one observed on the wire (registration is not
in any RFC; see docs/conformance.md):

  request   POST, Content-Type: application/json, body
            {"port": <IAX2 UDP port>,
             "data": {"nodes": {"<node>": {"node": "<node>", "passwd": "<password>", "remote": 0}}}}
  reply     JSON with "ipaddr" (the address the server saw), "port", "refresh"
            (seconds until the next registration) and "data"

Every request is checked against that contract and recorded with the
password replaced by ``<redacted>``: the mock compares the password with the
expected one itself and records only whether it matched and its length, so
nothing it records (and nothing a scenario copies into a report) holds the
password.

Modes (``RegistrationMock.mode``), switchable at any time:

  ok          200 with a registration reply (``refresh`` from ``refresh``, or
              the next value of ``refresh_sequence``)
  http_5xx    503 with a JSON body that otherwise looks like success
  malformed   200 with a body that is not JSON
  no_address  200 with JSON that has no ``ipaddr``
  timeout     read the request, then answer nothing for ``hold_s`` seconds
  down        stop listening (connection refused) until another mode is set
"""

from __future__ import annotations

import json
import threading
import time
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

REDACTED = "<redacted>"


class _Server(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

MODES = ("ok", "http_5xx", "malformed", "no_address", "timeout", "down")


def check_contract(body: bytes, content_type: str | None, method: str, *, node: str | None = None,
                   port: int | None = None) -> tuple[list[str], dict | None]:
    """Problems with a registration request (empty when it matches the
    contract) and the parsed body (``None`` if it is not JSON)."""
    problems: list[str] = []
    if method != "POST":
        problems.append(f"method {method}, want POST")
    if (content_type or "").split(";")[0].strip().lower() != "application/json":
        problems.append(f"Content-Type {content_type!r}, want application/json")
    try:
        doc = json.loads(body)
    except (ValueError, UnicodeDecodeError):
        return problems + ["body is not JSON"], None
    if not isinstance(doc, dict):
        return problems + ["body is not a JSON object"], doc
    if set(doc) != {"port", "data"}:
        problems.append(f"top-level members {sorted(doc)}, want ['data', 'port']")
    p = doc.get("port")
    if not isinstance(p, int) or isinstance(p, bool) or not 0 < p < 65536:
        problems.append(f"port {p!r} is not a UDP port number")
    elif port is not None and p != port:
        problems.append(f"port {p}, want {port}")
    data = doc.get("data")
    nodes = data.get("nodes") if isinstance(data, dict) else None
    if not isinstance(data, dict) or set(data) != {"nodes"} or not isinstance(nodes, dict) or len(nodes) != 1:
        problems.append("data must be {\"nodes\": {<one node>}}")
        return problems, doc
    (key, entry), = nodes.items()
    if not key.isdigit():
        problems.append(f"node key {key!r} is not a node number")
    if node is not None and key != node:
        problems.append(f"node key {key!r}, want {node!r}")
    if not isinstance(entry, dict) or set(entry) != {"node", "passwd", "remote"}:
        problems.append(f"node entry members {sorted(entry) if isinstance(entry, dict) else entry!r}, "
                        "want ['node', 'passwd', 'remote']")
        return problems, doc
    if entry["node"] != key:
        problems.append(f"node {entry['node']!r} differs from its key {key!r}")
    if not isinstance(entry["passwd"], str) or not entry["passwd"]:
        problems.append("passwd is not a non-empty string")
    if entry["remote"] != 0 or isinstance(entry["remote"], bool):
        problems.append(f"remote {entry['remote']!r}, want 0")
    return problems, doc


def redact(doc: Any) -> Any:
    """A copy of ``doc`` with every ``passwd`` value replaced."""
    if isinstance(doc, dict):
        return {k: (REDACTED if k == "passwd" else redact(v)) for k, v in doc.items()}
    if isinstance(doc, list):
        return [redact(v) for v in doc]
    return doc


def _passwords(doc: Any) -> list[Any]:
    if isinstance(doc, dict):
        out = [v for k, v in doc.items() if k == "passwd"]
        for v in doc.values():
            out += _passwords(v)
        return out
    if isinstance(doc, list):
        return [p for v in doc for p in _passwords(v)]
    return []


@dataclass
class Request:
    """One request as the mock recorded it (never holds the password)."""

    t: float  # time.monotonic() when the request was read
    mode: str
    method: str
    path: str
    content_type: str | None
    body: Any  # redacted JSON, or "<not JSON, n bytes>"
    problems: list[str]
    passwd_matches: bool | None  # None when no password was expected
    passwd_len: int | None
    status: int | None  # what the mock answered (None: no answer)

    def as_dict(self) -> dict:
        return {k: getattr(self, k) for k in self.__dataclass_fields__}


@dataclass
class RegistrationMock:
    """The mock service on 127.0.0.1. ``url`` is what the DUT is given."""

    password: str | None = None  # expected password (compared, never recorded)
    node: str | None = None
    port: int | None = None  # expected IAX2 port in the body
    mode: str = "ok"
    refresh: int = 60
    refresh_sequence: list[int] = field(default_factory=list)  # consumed first, then ``refresh``
    hold_s: float = 5.0  # how long "timeout" keeps the connection without answering
    ipaddr: str | None = None  # perceived address; default: the client's
    requests: list[Request] = field(default_factory=list)

    def __post_init__(self) -> None:
        self._lock = threading.Lock()
        self._server: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self._port = 0
        self._closing = threading.Event()

    # lifecycle ---------------------------------------------------------------
    def start(self) -> "RegistrationMock":
        self._listen()
        if self.mode == "down":
            self._stop_listening()
        return self

    def close(self) -> None:
        self._closing.set()
        self._stop_listening()

    def __enter__(self) -> "RegistrationMock":
        return self.start()

    def __exit__(self, *exc) -> None:
        self.close()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._port}/"

    def set_mode(self, mode: str) -> None:
        if mode not in MODES:
            raise ValueError(f"unknown mode {mode!r}")
        with self._lock:
            was = self.mode
            self.mode = mode
        if mode == "down" and was != "down":
            self._stop_listening()
        elif mode != "down" and self._server is None:
            self._listen()

    def times(self, mode: str | None = None) -> list[float]:
        with self._lock:
            return [r.t for r in self.requests if mode is None or r.mode == mode]

    def records(self) -> list[dict]:
        with self._lock:
            return [r.as_dict() for r in self.requests]

    # internals ---------------------------------------------------------------
    def _listen(self) -> None:
        mock = self

        class Handler(BaseHTTPRequestHandler):
            server_version = "asterism-regmock/1"
            sys_version = ""

            def log_message(self, *_a) -> None:  # silence http.server's stderr log
                pass

            def do_POST(self) -> None:  # noqa: N802
                mock._handle(self)

            def do_GET(self) -> None:  # noqa: N802
                mock._handle(self)

        last: OSError | None = None
        for _ in range(50):  # the port may linger briefly after "down"
            try:
                srv = _Server(("127.0.0.1", self._port), Handler)
                break
            except OSError as e:
                last = e
                time.sleep(0.05)
        else:
            raise RuntimeError(f"registration mock cannot listen on port {self._port}: {last}")
        self._server = srv
        self._port = srv.server_address[1]
        self._thread = threading.Thread(target=srv.serve_forever, kwargs={"poll_interval": 0.05},
                                        name="regmock", daemon=True)
        self._thread.start()

    def _stop_listening(self) -> None:
        srv, self._server = self._server, None
        if srv is not None:
            srv.shutdown()
            srv.server_close()

    def _next_refresh(self) -> int:
        if self.refresh_sequence:
            return self.refresh_sequence.pop(0)
        return self.refresh

    def _handle(self, h: BaseHTTPRequestHandler) -> None:
        t = time.monotonic()
        try:
            n = int(h.headers.get("Content-Length") or 0)
        except ValueError:
            n = 0
        raw = h.rfile.read(min(max(n, 0), 64 * 1024))
        ctype = h.headers.get("Content-Type")
        problems, doc = check_contract(raw, ctype, h.command, node=self.node, port=self.port)
        pw = _passwords(doc)
        matches = None
        if self.password is not None:
            matches = len(pw) == 1 and pw[0] == self.password
        with self._lock:
            mode = self.mode
            rec = Request(t=t, mode=mode, method=h.command, path=h.path, content_type=ctype,
                          body=redact(doc) if doc is not None else f"<not JSON, {len(raw)} bytes>",
                          problems=problems, passwd_matches=matches,
                          passwd_len=len(pw[0]) if len(pw) == 1 and isinstance(pw[0], str) else None,
                          status=None)
            self.requests.append(rec)
            refresh = self._next_refresh() if mode == "ok" else None
        del raw, doc, pw
        node = self.node or "0"
        seen = self.ipaddr or h.client_address[0]
        reply = {"ipaddr": seen, "port": self.port or 0, "refresh": refresh,
                 "data": {"nodes": {node: {"node": node, "status": "registered"}}}}
        if mode == "ok":
            self._send(h, rec, 200, json.dumps(reply).encode())
        elif mode == "http_5xx":
            self._send(h, rec, 503, json.dumps({**reply, "refresh": 60}).encode())
        elif mode == "malformed":
            self._send(h, rec, 200, b"<html><body>registration temporarily unavailable</body></html>",
                       "text/html")
        elif mode == "no_address":
            self._send(h, rec, 200, json.dumps({"port": self.port or 0, "refresh": 60, "data": {}}).encode())
        elif mode == "timeout":
            self._closing.wait(self.hold_s)
            h.close_connection = True
        else:  # "down" raced with a connection already accepted: drop it
            h.close_connection = True

    @staticmethod
    def _send(h: BaseHTTPRequestHandler, rec: Request, status: int, body: bytes,
              ctype: str = "application/json") -> None:
        rec.status = status
        try:
            h.send_response(status)
            h.send_header("Content-Type", ctype)
            h.send_header("Content-Length", str(len(body)))
            h.send_header("Connection", "close")
            h.end_headers()
            h.wfile.write(body)
        except OSError:
            pass
        h.close_connection = True
