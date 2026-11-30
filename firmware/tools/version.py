#!/usr/bin/env python3
"""Prints Asterism's version and checks that it lives in one place.

The version is `[workspace.package] version` in the root Cargo.toml. The
firmware workspace (a separate Cargo workspace) repeats it in
firmware/Cargo.toml, and every crate in both workspaces inherits it with
`version.workspace = true`. The firmware logs it at boot.

Usage: version.py [--tag TAG]

Prints the version. Exit 1 if the two workspaces disagree, if a crate sets
its own version, or if TAG (for example a pushed `v0.1.0`) is not
`v<version>`.
"""

from __future__ import annotations

import argparse
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load(path: Path) -> dict:
    with path.open("rb") as f:
        return tomllib.load(f)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tag", help="a release tag that must be v<version>")
    args = ap.parse_args()

    host = load(ROOT / "Cargo.toml")["workspace"]["package"].get("version")
    firmware = load(ROOT / "firmware/Cargo.toml")["workspace"]["package"].get("version")
    errs = []
    if not host:
        errs.append("Cargo.toml has no [workspace.package] version")
    if firmware != host:
        errs.append(f"firmware/Cargo.toml version {firmware!r} differs from Cargo.toml {host!r}")
    crates = sorted(ROOT.glob("crates/*/Cargo.toml")) + sorted(ROOT.glob("firmware/*/Cargo.toml"))
    for c in crates:
        v = load(c).get("package", {}).get("version")
        if v != {"workspace": True}:
            errs.append(f"{c.relative_to(ROOT)} must use version.workspace = true")
    if args.tag is not None and args.tag != f"v{host}":
        errs.append(f"tag {args.tag!r} is not v{host}")
    for e in errs:
        print(f"version: {e}", file=sys.stderr)
    if errs:
        return 1
    print(host)
    return 0


if __name__ == "__main__":
    sys.exit(main())
