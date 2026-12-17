"""`provision`'s prompts on a real terminal (#9).

When the secrets file is missing a required key, provision asks for it on
the terminal (the Wi-Fi passphrase and node password with hidden input),
offers 4569 as the default port, and offers to save the answers with mode
600. These tests drive provision.py on a pseudo-terminal, as a person would,
with `--no-flash` so no board is involved. Made-up values only.
"""

from __future__ import annotations

import os
import pty
import select
import signal
import sys
import tempfile
import time
import tomllib
from pathlib import Path

import pytest

PROVISION = Path(__file__).resolve().parents[3] / "firmware" / "tools" / "provision.py"

SSID = "example network #2"
# Spaces, a '#', quotes and non-ASCII: all must survive the prompt and the file.
PASSPHRASE = 'pass phrase # "quoted" café ünïcode'
NODE = "123456"
NODE_PASSWORD = "example-node-password-not-real"

if not hasattr(os, "forkpty"):
    pytest.skip("needs a pseudo-terminal (POSIX)", allow_module_level=True)


class Term:
    """provision.py running on a pseudo-terminal."""

    def __init__(self, args: list[str], cwd: Path):
        self.out = b""
        pid, fd = os.forkpty()
        if pid == 0:  # child
            os.chdir(cwd)
            os.execv(sys.executable, [sys.executable, str(PROVISION), *args])
        self.pid, self.fd = pid, fd

    def read_until(self, text: str, timeout: float = 20.0) -> str:
        want = text.encode()
        end = time.monotonic() + timeout
        while want not in self.out:
            left = end - time.monotonic()
            if left <= 0:
                raise AssertionError(f"timed out waiting for {text!r}; got:\n{self.text()}")
            r, _, _ = select.select([self.fd], [], [], left)
            if r:
                try:
                    chunk = os.read(self.fd, 4096)
                except OSError:
                    chunk = b""
                if not chunk:
                    raise AssertionError(f"provision ended before {text!r}; got:\n{self.text()}")
                self.out += chunk
        return self.text()

    def send(self, line: str) -> None:
        os.write(self.fd, line.encode() + b"\r")

    def interrupt(self) -> None:
        os.write(self.fd, b"\x03")  # Ctrl+C, as the terminal sends it

    def wait(self, timeout: float = 60.0) -> int:
        end = time.monotonic() + timeout
        while True:
            try:
                r, _, _ = select.select([self.fd], [], [], 0.2)
                if r:
                    chunk = os.read(self.fd, 4096)
                    self.out += chunk
            except OSError:
                pass
            done, status = os.waitpid(self.pid, os.WNOHANG)
            if done:
                os.close(self.fd)
                return os.waitstatus_to_exitcode(status)
            if time.monotonic() > end:
                os.kill(self.pid, signal.SIGKILL)
                raise AssertionError(f"provision did not finish; got:\n{self.text()}")

    def text(self) -> str:
        return self.out.decode("utf-8", "replace")


def answer_all(t: Term, save: str) -> None:
    t.read_until("Wi-Fi network name (SSID)")
    t.send(SSID)
    t.read_until("Wi-Fi passphrase")
    t.send(PASSPHRASE)
    t.read_until("AllStarLink node number")
    t.send(NODE)
    t.read_until("IAX2 UDP port [4569]")
    t.send("")  # take the default
    t.read_until("Node password")
    t.send(NODE_PASSWORD)
    t.read_until("Save these answers")
    t.send(save)


def leftovers() -> set[str]:
    """provision's own temporary directories (they hold secrets)."""
    return {p.name for p in Path(tempfile.gettempdir()).glob("asterism-nvs-*")}


def args_for(secrets: Path, tmp: Path) -> list[str]:
    return ["--secrets", str(secrets), "--no-flash", "--out", str(tmp / "nvs.bin")]


def test_no_file_prompts_hides_secrets_and_saves_mode_600(tmp_path):
    before = leftovers()
    secrets = tmp_path / "secrets.toml"
    t = Term(args_for(secrets, tmp_path), tmp_path)
    answer_all(t, "y")
    t.read_until("saved ")
    t.wait()
    out = t.text()
    # Hidden input is never echoed back to the terminal.
    assert PASSPHRASE not in out
    assert NODE_PASSWORD not in out
    # Visible input is.
    assert SSID in out
    assert secrets.exists()
    assert secrets.stat().st_mode & 0o777 == 0o600
    saved = tomllib.loads(secrets.read_text())
    assert saved["wifi_ssid"] == SSID
    assert saved["wifi_pass"] == PASSPHRASE
    assert saved["node_number"] == NODE
    assert saved["iax_port"] == "4569"
    assert saved["node_password"] == NODE_PASSWORD
    assert leftovers() <= before


def test_declining_the_save_offer_writes_nothing(tmp_path):
    secrets = tmp_path / "secrets.toml"
    t = Term(args_for(secrets, tmp_path), tmp_path)
    answer_all(t, "n")
    t.wait()
    assert not secrets.exists()


def test_file_missing_only_the_passphrase_asks_only_for_it(tmp_path):
    secrets = tmp_path / "secrets.toml"
    secrets.write_text(f'wifi_ssid = "{SSID}"\nnode_number = "{NODE}"\nnode_password = "{NODE_PASSWORD}"\n')
    os.chmod(secrets, 0o600)
    t = Term(args_for(secrets, tmp_path), tmp_path)
    t.read_until("Wi-Fi passphrase")
    t.send(PASSPHRASE)
    t.read_until("IAX2 UDP port [4569]")
    t.send("")
    t.read_until("Save these answers")
    t.send("y")
    t.read_until("saved ")
    t.wait()
    out = t.text()
    assert "Wi-Fi network name" not in out
    assert "AllStarLink node number" not in out
    assert PASSPHRASE not in out
    saved = tomllib.loads(secrets.read_text())
    assert saved["wifi_pass"] == PASSPHRASE and saved["wifi_ssid"] == SSID
    assert secrets.stat().st_mode & 0o777 == 0o600


@pytest.mark.parametrize("at", ["Wi-Fi network name (SSID)", "Wi-Fi passphrase", "Node password", "Save these answers"])
def test_ctrl_c_at_any_prompt_writes_nothing(tmp_path, at):
    before = leftovers()
    secrets = tmp_path / "secrets.toml"
    t = Term(args_for(secrets, tmp_path), tmp_path)
    answers = [
        ("Wi-Fi network name (SSID)", SSID),
        ("Wi-Fi passphrase", PASSPHRASE),
        ("AllStarLink node number", NODE),
        ("IAX2 UDP port [4569]", ""),
        ("Node password", NODE_PASSWORD),
        ("Save these answers", None),
    ]
    for prompt, value in answers:
        t.read_until(prompt)
        if prompt == at:
            t.interrupt()
            break
        t.send(value or "")
    code = t.wait()
    assert code != 0
    assert not secrets.exists()
    assert not (tmp_path / "nvs.bin").exists()
    assert PASSPHRASE not in t.text()
    # Only what the test made is left in the directory.
    assert sorted(p.name for p in tmp_path.iterdir()) == []
    assert leftovers() <= before
