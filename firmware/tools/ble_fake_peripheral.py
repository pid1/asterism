#!/usr/bin/env python3
"""Serves the setup page (docs/setup/index.html) on localhost with a stand-in
for Web Bluetooth that talks to the fake peripheral (the firmware's
onboarding state machine, `cargo run -p asterism-ble-onboard --example
fake-peripheral`). For trying the page's flow and look without a board or
a radio; it does not test Bluetooth itself, pairing dialogs or MTUs.

Usage (from the repository root):
  cargo build -p asterism-ble-onboard --example fake-peripheral
  python3 firmware/tools/ble_fake_peripheral.py [--port 8732] [--button]

then open http://localhost:8732/ . `--button` fakes a board without a
display; press its button with http://localhost:8732/press?short (or
?long).
"""

from __future__ import annotations

import argparse
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PAGE = ROOT / "docs" / "setup" / "index.html"
FAKE = ROOT / "target" / "debug" / "examples" / "fake-peripheral"

# Replaces navigator.bluetooth before the page's own script runs.
SHIM = """<script>
(() => {
  const cmd = async (line) => {
    const r = await fetch("/cmd", { method: "POST", body: line });
    const t = (await r.text()).trim();
    if (t.startsWith("err ")) throw new DOMException("GATT operation failed (ATT error 0x" + t.slice(4) + ")", "NotSupportedError");
    return t.slice(3);
  };
  const hex = (b) => Array.from(new Uint8Array(b.buffer || b, b.byteOffset || 0, b.byteLength)).map((x) => x.toString(16).padStart(2, "0")).join("");
  const unhex = (s) => new DataView(new Uint8Array((s.match(/../g) || []).map((x) => parseInt(x, 16))).buffer);
  const names = { "49370002": "info", "49370003": "setting", "49370004": "control", "49370005": "status" };
  const device = new EventTarget();
  device.name = "Asterism-FAKE";
  device.gatt = {
    connected: false,
    async connect() {
      await cmd("connect");
      this.connected = true;
      return {
        async getPrimaryService() {
          return {
            async getCharacteristic(u) {
              const n = names[u.slice(0, 8)];
              return {
                async readValue() { return unhex(await cmd("read " + n)); },
                async writeValueWithResponse(v) { await cmd("write " + n + " " + hex(v)); },
              };
            },
          };
        },
      };
    },
    disconnect() { cmd("disconnect"); this.connected = false; device.dispatchEvent(new Event("gattserverdisconnected")); },
  };
  Object.defineProperty(navigator, "bluetooth", { value: { async requestDevice() { return device; } } });
})();
</script>
"""


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--port", type=int, default=8732)
    ap.add_argument("--button", action="store_true")
    a = ap.parse_args()
    proc = subprocess.Popen([str(FAKE)] + (["--button"] if a.button else []),
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    lock = threading.Lock()

    def ask(line: str) -> str:
        with lock:
            assert proc.stdin and proc.stdout
            proc.stdin.write(line + "\n")
            proc.stdin.flush()
            return proc.stdout.readline()

    class Handler(BaseHTTPRequestHandler):
        def _send(self, body: bytes, ctype: str = "text/plain") -> None:
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path.startswith("/press"):
                self._send(ask("press " + ("long" if "long" in self.path else "short")).encode())
                return
            html = PAGE.read_text()
            # Drop the page's CSP for the shim's fetch and inline script.
            html = html.replace('<meta http-equiv="Content-Security-Policy"', '<meta name="csp-disabled-for-test"')
            html = html.replace("<script>", SHIM + "<script>", 1)
            self._send(html.encode(), "text/html; charset=utf-8")

        def do_POST(self):
            n = int(self.headers.get("Content-Length", "0"))
            self._send(ask(self.rfile.read(n).decode()).encode())

        def log_message(self, *_):
            pass

    print(f"setup page with a fake board on http://localhost:{a.port}/")
    try:
        ThreadingHTTPServer(("127.0.0.1", a.port), Handler).serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        proc.terminate()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
