#!/usr/bin/env python3
"""Proves check_image_secrets.py catches credentials, using dummy values.

A check that never fails proves nothing, so this plants known dummy
credentials into copies of real firmware images and expects the check to
find each one:

1. with a dummy secrets file and the untouched images: the check passes;
2. for each checked key, raw and as UTF-16LE, a copy of the first image with
   that dummy value planted in its middle: the check fails, names the key,
   and does not print the value.

The dummy values are made up here and are not anyone's credentials. Exit 0
when every case behaves; exit 1 otherwise.

Usage: check_image_secrets_selftest.py FILE...
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "check_image_secrets.py"

DUMMY = {
    "wifi_ssid": "selftest-network-7c1e",
    "wifi_pass": "selftest-passphrase-not-real-41d9",
    "node_password": "selftest-node-password-b06a",
    "test_client_secret": "selftest-client-secret-not-real-93f2e8",
    "web_admin_password": "selftest-admin-password-5be1",
}
# Client accounts ([[client]] tables): the check names them by position.
DUMMY_CLIENTS = {
    "client 1 secret": "selftest-account-one-not-real-5a0c71",
    "client 2 secret": "selftest-account-two-not-real-e83b24",
}


def run(secrets: Path, files: list[Path]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECK), "--secrets", str(secrets), *map(str, files)],
        capture_output=True,
        text=True,
    )


def main() -> int:
    files = [Path(a) for a in sys.argv[1:]]
    if not files:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2
    failures = []
    with tempfile.TemporaryDirectory(prefix="asterism-selftest-") as tmp:
        tmp = Path(tmp)
        secrets = tmp / "secrets.toml"
        secrets.write_text(
            "".join(f'{k} = "{v}"\n' for k, v in DUMMY.items())
            + "".join(
                f'[[client]]\nusername = "selftest-{i}"\nsecret = "{v}"\n'
                for i, v in enumerate(DUMMY_CLIENTS.values(), 1)
            )
        )

        r = run(secrets, files)
        if r.returncode != 0:
            failures.append(f"clean images: expected exit 0, got {r.returncode}: {r.stdout.strip()}")

        base = files[0].read_bytes()
        mid = len(base) // 2
        cases = 0
        for key, value in {**DUMMY, **DUMMY_CLIENTS}.items():
            for enc in ("utf-8", "utf-16-le"):
                planted = tmp / f"planted-{key}-{enc}.bin"
                planted.write_bytes(base[:mid] + value.encode(enc) + base[mid:])
                r = run(secrets, [planted])
                cases += 1
                out = r.stdout + r.stderr
                if r.returncode != 1 or f"FOUND {key}" not in out:
                    failures.append(f"{key} ({enc}) planted: expected FOUND and exit 1, got exit {r.returncode}")
                if value in out:
                    failures.append(f"{key} ({enc}): the check printed the value")
                planted.unlink()

    for f in failures:
        print(f"secrets check self-test: FAILED: {f}", file=sys.stderr)
    if failures:
        return 1
    print(
        f"secrets check self-test: passed: clean images pass; all {cases} planted dummy values "
        f"({', '.join([*DUMMY, *DUMMY_CLIENTS])}; raw and UTF-16LE) were caught"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
