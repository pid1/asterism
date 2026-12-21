#!/usr/bin/env python3
"""Scores 8 kHz speech with ViSQOL (speech mode, lattice model): AUD-01.

Runs in its own virtual environment (`visqol-setup`), not the harness's:

    python score.py REF.wav DEGRADED.wav [REF DEGRADED ...]

prints a JSON list of MOS-LQO scores, one per pair. ViSQOL's speech mode wants
16 kHz, so both files are upsampled the same way.
"""

import json
import sys

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly
from visqol import VisqolApi


def load(path: str) -> np.ndarray:
    x, rate = sf.read(path)
    if rate != 8000 or x.ndim != 1:
        raise SystemExit(f"{path}: need 8 kHz mono")
    return resample_poly(x, 2, 1)


def main(argv: list[str]) -> None:
    if not argv or len(argv) % 2:
        raise SystemExit(__doc__)
    api = VisqolApi()
    # Without the lattice model ViSQOL falls back to an older mapping that
    # scores far too high; ask for it outright so that its absence is an error.
    api.create(mode="speech", use_lattice_model=True)
    print(json.dumps([
        round(float(api.measure_from_arrays(load(r), load(d), sample_rate=16000).moslqo), 3)
        for r, d in zip(argv[::2], argv[1::2])
    ]))


if __name__ == "__main__":
    main(sys.argv[1:])
