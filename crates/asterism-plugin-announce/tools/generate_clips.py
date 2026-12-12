#!/usr/bin/env python3
"""Optional: generates your own phrase-bank clips for every phrase in
phrases.txt with the ElevenLabs text-to-speech API, using your own account,
as 8 kHz mu-law (`ulaw_8000`), one file per phrase: <out>/<name>.ulaw (or
.wav if the service wraps the audio). See docs/announcements.md.

Then pack them and write them to your board:

    cargo run -p asterism-plugin-announce --example phrasebank -- build <out> target/phrases-elevenlabs.bin
    flash-phrases target/phrases-elevenlabs.bin

The clips are for your own node, under ElevenLabs' terms for your account.
Do not commit them to Asterism or redistribute them with it: Asterism ships
no voice audio. So that they cannot end up in a commit by accident, <out>
must be outside this repository or under its git-ignored target/ directory
(for example target/elevenlabs-clips).

The API key is read from the environment variable ELEVENLABS_API_KEY, inside
this script. It is never taken from the command line (process listings show
arguments) and never printed or logged, not even in errors.

Usage:
  generate_clips.py --voice VOICE_ID --out DIR [--model MODEL] [--only NAME,...] [--dry-run]

  --voice    ElevenLabs voice id (not secret)
  --out      directory for the clips (created; existing clips are kept unless --force)
  --model    model id (default eleven_multilingual_v2)
  --only     comma-separated phrase names to (re)generate
  --force    overwrite clips that already exist
  --dry-run  list the requests and the character count (what is billed) and
             stop; needs no key and makes no request

Standard library only.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

WORD_LIST = Path(__file__).resolve().parent.parent / "phrases.txt"
REPO = Path(__file__).resolve().parents[3]
API = "https://api.elevenlabs.io/v1/text-to-speech/"
KEY_ENV = "ELEVENLABS_API_KEY"
OUTPUT_FORMAT = "ulaw_8000"


def read_word_list(path: Path = WORD_LIST) -> list[tuple[int, str, str]]:
    """(id, name, text) for every phrase, as in phrases.txt."""
    out = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        ident, name, text = line.split(" ", 2)
        out.append((int(ident), name, text.strip()))
    return out


def request(voice: str, model: str, text: str, key: str) -> urllib.request.Request:
    url = API + urllib.parse.quote(voice, safe="") + "?" + urllib.parse.urlencode({"output_format": OUTPUT_FORMAT})
    body = json.dumps({"text": text, "model_id": model}).encode()
    return urllib.request.Request(
        url,
        data=body,
        method="POST",
        headers={"xi-api-key": key, "Content-Type": "application/json", "Accept": "*/*"},
    )


def out_allowed(out: Path) -> bool:
    """Outside the repository, or under its git-ignored target/."""
    out = out.resolve()
    return not out.is_relative_to(REPO) or out.is_relative_to(REPO / "target")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--voice", required=True)
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--model", default="eleven_multilingual_v2")
    ap.add_argument("--only", default="")
    ap.add_argument("--force", action="store_true")
    ap.add_argument("--dry-run", action="store_true")
    a = ap.parse_args()

    if not out_allowed(a.out):
        print(f"--out {a.out} is inside the repository: use target/elevenlabs-clips or a directory "
              "outside it (generated clips must not be committed)", file=sys.stderr)
        return 2
    phrases = read_word_list()
    if a.only:
        wanted = {n.strip() for n in a.only.split(",") if n.strip()}
        unknown = wanted - {name for _, name, _ in phrases}
        if unknown:
            print(f"unknown phrase name(s): {', '.join(sorted(unknown))}", file=sys.stderr)
            return 2
        phrases = [p for p in phrases if p[1] in wanted]
    todo = [p for p in phrases if a.force or not any((a.out / f"{p[1]}{ext}").exists() for ext in (".ulaw", ".wav"))]
    chars = sum(len(text) for _, _, text in todo)
    print(f"{len(todo)} clip(s) to generate, {chars} characters, voice {a.voice}, model {a.model}, {OUTPUT_FORMAT}")
    for ident, name, text in todo:
        print(f"  {ident:>3} {name:<18} {text!r}")
    if a.dry_run or not todo:
        return 0

    key = os.environ.get(KEY_ENV, "")
    if not key:
        print(f"set {KEY_ENV} in the environment (it is never read from the command line)", file=sys.stderr)
        return 2
    a.out.mkdir(parents=True, exist_ok=True)
    for ident, name, text in todo:
        try:
            with urllib.request.urlopen(request(a.voice, a.model, text, key), timeout=60) as r:
                audio = r.read()
        except urllib.error.HTTPError as e:
            # Status only: the response body and headers are not printed.
            print(f"{name}: HTTP {e.code} {e.reason}", file=sys.stderr)
            return 1
        except urllib.error.URLError as e:
            print(f"{name}: request failed ({type(e.reason).__name__})", file=sys.stderr)
            return 1
        if not audio:
            print(f"{name}: empty response", file=sys.stderr)
            return 1
        ext = ".wav" if audio[:4] == b"RIFF" else ".ulaw"
        path = a.out / f"{name}{ext}"
        path.write_bytes(audio)
        print(f"  wrote {path} ({len(audio)} bytes, {len(audio) / 8000:.2f} s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
