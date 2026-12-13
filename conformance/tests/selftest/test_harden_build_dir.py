"""harden.py finds the build's generated sdkconfig in both Cargo build layouts."""

from __future__ import annotations

import importlib.util
import os
from pathlib import Path

import pytest

HARDEN = Path(__file__).resolve().parents[3] / "firmware" / "tools" / "harden.py"


@pytest.fixture(scope="module")
def harden():
    spec = importlib.util.spec_from_file_location("asterism_harden", HARDEN)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader
    spec.loader.exec_module(mod)
    return mod


def _sdkconfig(path: Path, mtime: int) -> Path:
    path.parent.mkdir(parents=True)
    path.write_text("CONFIG_IDF_TARGET=\"esp32s3\"\n")
    os.utime(path, (mtime, mtime))
    return path


def test_finds_the_old_layout(harden, tmp_path):
    want = _sdkconfig(tmp_path / "build" / "esp-idf-sys-0123abcd" / "out" / "sdkconfig", 100)
    assert harden.generated_sdkconfig(tmp_path) == want


def test_finds_the_new_layout(harden, tmp_path):
    want = _sdkconfig(tmp_path / "build" / "esp-idf-sys" / "0123abcd" / "out" / "sdkconfig", 100)
    assert harden.generated_sdkconfig(tmp_path) == want


def test_takes_the_newest_of_both(harden, tmp_path):
    _sdkconfig(tmp_path / "build" / "esp-idf-sys-0123abcd" / "out" / "sdkconfig", 100)
    want = _sdkconfig(tmp_path / "build" / "esp-idf-sys" / "4567ef01" / "out" / "sdkconfig", 200)
    assert harden.generated_sdkconfig(tmp_path) == want


def test_none_is_an_error(harden, tmp_path):
    with pytest.raises(harden.HardenError):
        harden.generated_sdkconfig(tmp_path)
